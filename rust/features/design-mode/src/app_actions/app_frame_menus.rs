//! Live app frame header menus (`renderer/design/app-frame-menus.tsx`):
//! - `AppDeviceMenu` (device preset radio menu + Custom viewport popover)
//! - `AppMoreMenu` (Add view at width submenu + Custom popover, Check consistency, Explore 3
//!   directions, Ready for dev / Handoff PR, Adopt v<n>… + Adopt confirmation alertdialog,
//!   Duplicate page as variant, Move page file to Trash… + Trash alertdialog, Remove from canvas)

use aiden_design_core::app_devices::{APP_DEVICE_NAMES, AppDevice};
use aiden_design_core::app_directions::{AdoptCanvasInput, adopt_locked_frames, direction_of, set_directions};
use aiden_design_core::app_frame::{APP_DEFAULT_VIEWPORT, AppFrameLimits, AppViewport};
use aiden_design_core::ready_for_dev::ReadyForDevStatus;
use aiden_design_core::schema::{DesignCanvas, DesignFrame};
use aiden_keymap::{KeyboardPlatform, aria_key_shortcut_for_platform, pretty_accelerator_for_platform};
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size as ButtonSize, Variant as ButtonVariant};
use aiden_ui::components::field::hover_border;
use aiden_ui::components::overlay::{
    MenuEntry, MenuHandlers, MenuItem, MenuKey, MenuNav, MenuState, MenuTone, PopupMotion, menu, menu_trigger,
    popup_motion,
};
use aiden_ui::focus_return::{ClosingFocus, return_closing_focus};
use aiden_ui::layers::LayerStack;
use aiden_ui::motion::Motion;
use aiden_ui::pal::{Pal, Tone, to_shadow};
use aiden_ui::typo::Type;
use rune::{Align, El, HasPopup, Key, LiveRegion, PointerButton, Side, TextEdit, Tx, col, el, icon, row, text};

use crate::app_actions::app_adopt::{
    AdoptOpener, AdoptSideEffects, AdoptState, AdoptStatus, DesignAdoptPlan, adopt_asks_aiden, adopt_message,
};
use crate::app_actions::app_page_actions::AppViewSize;

/// Viewport dimensions alias (`AppViewportSize`).
pub type AppViewportSize = AppViewport;

/// The line a disabled Adopt shows in the menu and on the header button (`ADOPT_LOCKED_REASON`).
pub const ADOPT_LOCKED_REASON: &str = "Unlock the frames first";

/// Allowed viewport side range string (`200–4000`).
pub const VIEWPORT_RANGE_HELP: &str = "200–4000";

/// Returns the device whose preset size matches `viewport` exactly, if any (`deviceOf`).
pub fn device_of(viewport: AppViewport) -> Option<AppDevice> {
    APP_DEVICE_NAMES.into_iter().find(|&device| {
        let preset = device.preset();
        preset.width == viewport.width && preset.height == viewport.height
    })
}

/// Parses a typed viewport side: 1–4 ASCII digits in `200..=4000` (`typedSide`).
pub fn typed_side(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 4 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let side = trimmed.parse::<i64>().ok()?;
    (AppFrameLimits::MIN_VIEWPORT..=AppFrameLimits::MAX_VIEWPORT).contains(&side).then_some(side)
}

/// Direction summary for a frame (`AppDirectionInfo`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDirectionInfo {
    pub n: u8,
    pub original_route: String,
    pub locked: bool,
}

/// Computes [`AppDirectionInfo`] for `frame_id` on `doc`, matching the canvas node context (S345).
pub fn direction_info_of(doc: &DesignCanvas, frame_id: &str) -> Option<AppDirectionInfo> {
    let found = direction_of(doc, frame_id)?;
    let set = set_directions(doc, found.original);
    let paths: Vec<&str> = set.paths.iter().map(String::as_str).collect();
    let app_root = found.direction.app_root.as_deref().unwrap_or(".");
    let locked = adopt_locked_frames(
        doc,
        AdoptCanvasInput { original_id: &found.original.id, app_root, direction_paths: &paths },
    );
    Some(AppDirectionInfo {
        n: found.n,
        original_route: found.original.route.clone().unwrap_or_else(|| "/".to_owned()),
        locked: !locked.is_empty(),
    })
}

/// The Adopt confirmation dialog's visible title (`adoptTitle`).
pub fn adopt_title(n: Option<u8>, original_route: Option<&str>) -> String {
    let route = original_route.filter(|r| !r.is_empty());
    match (n, route) {
        (None, Some(r)) => format!("Adopt a direction into {r}?"),
        (None, None) => "Adopt this direction?".to_owned(),
        (Some(n), Some(r)) => format!("Adopt v{n} into {r}?"),
        (Some(n), None) => format!("Adopt v{n}?"),
    }
}

/// Plain text rendered inside the Adopt dialog's single polite live region.
pub fn adopt_live_region_text(state: &AdoptState, original_route: Option<&str>) -> String {
    match &state.status {
        AdoptStatus::Checking => "Checking the page files…".to_owned(),
        AdoptStatus::Refused { error, at } => adopt_message(*error, &at.clone().unwrap_or_default()),
        AdoptStatus::Ready { plan, changed } => adopt_plan_text(plan, *changed, original_route),
        AdoptStatus::Adopting { plan } => adopt_plan_text(plan, false, original_route),
    }
}

fn adopt_plan_text(plan: &DesignAdoptPlan, changed: bool, original_route: Option<&str>) -> String {
    let mut lines = Vec::new();
    if changed {
        lines.push("The page's files changed. Check the list again.".to_owned());
    }
    lines.push(format!("{} gets v{}'s code.", plan.original.file, plan.n));
    lines.push("To the Trash:".to_owned());
    for entry in &plan.trashed {
        lines.push(entry.file.clone());
    }
    lines.push(adopt_frames_sentence(plan, original_route));
    lines.push("You can undo this.".to_owned());
    lines.join("\n")
}

fn adopt_frames_sentence(plan: &DesignAdoptPlan, original_route: Option<&str>) -> String {
    let views_of = if plan.original.route.is_empty() { original_route } else { Some(plan.original.route.as_str()) };
    let frames_sentence = if plan.frames == 1 {
        "1 frame leaves the canvas.".to_owned()
    } else {
        format!("{} frames leave the canvas.", plan.frames)
    };
    let views_suffix = match (plan.views > 0, views_of) {
        (true, Some(route)) if !route.is_empty() => format!(" Views of {route} stay."),
        _ => String::new(),
    };
    format!("{frames_sentence}{views_suffix}")
}

// ── AppViewportFields ────────────────────────────────────────────────────────

/// State of the Width/Height numeric form (`AppViewportFields`).
#[derive(Clone, Debug)]
pub struct AppViewportFieldsState {
    pub width: TextEdit,
    pub height: TextEdit,
    pub width_focused: bool,
    pub height_focused: bool,
}

impl AppViewportFieldsState {
    /// Initializes Width and Height from `initial`.
    pub fn new(initial: AppViewport) -> Self {
        Self {
            width: TextEdit::new(initial.width.to_string()),
            height: TextEdit::new(initial.height.to_string()),
            width_focused: false,
            height_focused: false,
        }
    }

    /// Validated width side, if in `200..=4000`.
    pub fn width_value(&self) -> Option<i64> {
        typed_side(&self.width.text)
    }

    /// Validated height side, if in `200..=4000`.
    pub fn height_value(&self) -> Option<i64> {
        typed_side(&self.height.text)
    }

    /// Validated viewport when both Width and Height are whole numbers in range.
    pub fn parsed(&self) -> Option<AppViewport> {
        Some(AppViewport { width: self.width_value()?, height: self.height_value()? })
    }
}

/// Element keys for [`app_viewport_fields`].
pub struct ViewportFieldKeys {
    pub width: String,
    pub height: String,
    pub width_help: String,
    pub height_help: String,
    pub cancel: String,
    pub submit: String,
}

impl ViewportFieldKeys {
    pub fn new(prefix: &str) -> Self {
        Self {
            width: format!("{prefix}-width"),
            height: format!("{prefix}-height"),
            width_help: format!("{prefix}-width-help"),
            height_help: format!("{prefix}-height-help"),
            cancel: format!("{prefix}-cancel"),
            submit: format!("{prefix}-submit"),
        }
    }
}

/// Shared Width/Height custom viewport form used by [`app_viewport_fields`], [`app_device_menu`],
/// and [`app_more_menu`]. Uses the same shell styling and focus-within treatment as
/// `aiden_ui::components::field::input_submitting` (`hover_border`, `focus_within_flat`, focus fill
/// deepening to `p.control`).
#[allow(clippy::too_many_arguments, reason = "explicit Rune state accessors and theme tokens")]
pub fn viewport_fields<S: 'static>(
    prefix: &str,
    fields: &AppViewportFieldsState,
    submit_label: &str,
    width_edit: impl Fn(&mut S) -> &mut TextEdit + 'static,
    height_edit: impl Fn(&mut S) -> &mut TextEdit + 'static,
    set_width_focus: impl Fn(&mut S, bool) + 'static,
    set_height_focus: impl Fn(&mut S, bool) + 'static,
    on_submit: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    on_cancel: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let keys = ViewportFieldKeys::new(prefix);
    let w_valid = fields.width_value().is_some();
    let h_valid = fields.height_value().is_some();
    let can_submit = w_valid && h_valid;

    type EditAccess<T> = Box<dyn Fn(&mut T) -> &mut TextEdit>;
    type FocusSetter<T> = Box<dyn Fn(&mut T, bool)>;
    type SubmitHandler<T> = Box<dyn Fn(&mut T, &mut Tx)>;

    let build_field = |key: String,
                       help_key: String,
                       name: &str,
                       edit: &TextEdit,
                       focused: bool,
                       valid: bool,
                       on_edit: EditAccess<S>,
                       set_focus: FocusSetter<S>,
                       submit: SubmitHandler<S>|
     -> El {
        let mut field = rune::text_input(edit, t.regular)
            .no_focus_ring()
            .on_focus_change(move |s: &mut S, on: bool, _| set_focus(s, on))
            .key(key.clone())
            .label(name.to_owned())
            .single_line()
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .on_edit(move |s: &mut S| on_edit(s))
            .on_submit(move |s: &mut S, tx| submit(s, tx));
        if !valid {
            field = field.invalid(true).described_by(help_key.clone());
        }
        let fill = if focused {
            p.control
        } else if !valid {
            p.status(Tone::Red).surface
        } else {
            p.input
        };
        let shell = row()
            .key(format!("{key}-shell"))
            .items_center()
            .w(96.0)
            .h(32.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(hover_border(p))
            .fill(fill)
            .focus_within_flat()
            .child(field);
        let mut block = col().gap(4.0).child(text(name.to_owned()).font(t.small).color(p.text2)).child(shell);
        if !valid {
            block = block.child(text(VIEWPORT_RANGE_HELP).key(help_key).font(t.small).color(p.status(Tone::Red).ink));
        }
        block
    };

    let width_col = build_field(
        keys.width,
        keys.width_help,
        "Width",
        &fields.width,
        fields.width_focused,
        w_valid,
        Box::new(width_edit),
        Box::new(set_width_focus),
        Box::new(on_submit.clone()),
    );
    let height_col = build_field(
        keys.height,
        keys.height_help,
        "Height",
        &fields.height,
        fields.height_focused,
        h_valid,
        Box::new(height_edit),
        Box::new(set_height_focus),
        Box::new(on_submit.clone()),
    );

    let on_cancel_key = on_cancel.clone();
    col()
        .key(format!("{prefix}-form"))
        .gap(12.0)
        .on_key(move |s: &mut S, ev, tx| {
            if ev.key == Key::Escape {
                on_cancel_key(s, tx);
                return true;
            }
            false
        })
        .child(row().gap(12.0).child(width_col).child(height_col))
        .child(
            row()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new(keys.cancel, "Cancel")
                        .size(ButtonSize::Small)
                        .variant(ButtonVariant::Muted)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut S, tx| on_cancel(s, tx))
                        .build(p, t),
                )
                .child(
                    Button::new(keys.submit, submit_label)
                        .size(ButtonSize::Small)
                        .variant(ButtonVariant::Filled)
                        .disabled(!can_submit)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut S, tx| on_submit(s, tx))
                        .build(p, t),
                ),
        )
}

/// Builds the Width/Height custom viewport form using function-pointer state accessors.
#[allow(clippy::too_many_arguments, reason = "explicit Rune state accessors and theme tokens")]
pub fn app_viewport_fields<S: 'static>(
    prefix: &str,
    fields: &AppViewportFieldsState,
    submit_label: &str,
    width_edit: fn(&mut S) -> &mut TextEdit,
    height_edit: fn(&mut S) -> &mut TextEdit,
    set_width_focus: fn(&mut S, bool),
    set_height_focus: fn(&mut S, bool),
    on_submit: fn(&mut S, &mut Tx),
    on_cancel: fn(&mut S, &mut Tx),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    viewport_fields(
        prefix,
        fields,
        submit_label,
        width_edit,
        height_edit,
        set_width_focus,
        set_height_focus,
        on_submit,
        on_cancel,
        m,
        p,
        t,
    )
}

// ── AppDeviceMenu ────────────────────────────────────────────────────────────

/// State of [`app_device_menu`] (`AppDeviceMenu`).
#[derive(Clone, Debug, Default)]
pub struct AppDeviceMenuState {
    pub menu: MenuState,
    pub custom: Option<AppViewportFieldsState>,
    pub layers: LayerStack,
}

impl AppDeviceMenuState {
    /// Creates a closed device menu.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens or closes the dropdown menu.
    pub fn set_menu_open(&mut self, open: bool, highlight_first: bool) {
        self.menu.set_open(&mut self.layers, open, highlight_first);
    }

    /// Opens the Custom viewport popover initialized to `initial` and focuses Width.
    pub fn open_custom(&mut self, prefix: &str, initial: AppViewport, tx: &mut Tx) {
        self.menu.set_open(&mut self.layers, false, false);
        self.custom = Some(AppViewportFieldsState::new(initial));
        tx.focus(ViewportFieldKeys::new(&format!("{prefix}-custom")).width, false);
    }

    /// Closes the Custom viewport popover and returns focus to the device button.
    pub fn close_custom(&mut self, prefix: &str, tx: &mut Tx) {
        self.custom = None;
        let trigger = format!("{prefix}-trigger");
        return_closing_focus(Some(&trigger), &ClosingFocus::default(), tx.focus_visible(), tx);
    }
}

/// Builds the device preset dropdown entries for `viewport`.
pub fn device_menu_entries(viewport: AppViewport) -> Vec<MenuEntry> {
    let active = device_of(viewport);
    let mut entries = vec![MenuEntry::Label("Viewport".to_owned())];
    for device in APP_DEVICE_NAMES {
        let preset = device.preset();
        entries.push(MenuEntry::Radio {
            item: MenuItem::new(device.as_str(), preset.label).detail(format!("{} × {}", preset.width, preset.height)),
            checked: active == Some(device),
        });
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(MenuItem::new("custom", "Custom…")));
    entries
}

/// Trigger accessible name and visible label for `AppDeviceMenu`.
pub fn device_button_labels(viewport: AppViewport, compact: bool) -> (String, String) {
    let device = device_of(viewport);
    let size = format!("{} × {}", viewport.width, viewport.height);
    let spoken = match device {
        Some(d) => format!("Viewport, {}, {} by {}", d.preset().label, viewport.width, viewport.height),
        None => format!("Viewport, {} by {}", viewport.width, viewport.height),
    };
    let visible = if compact {
        String::new()
    } else if let Some(d) = device {
        d.preset().label.to_owned()
    } else {
        size
    };
    (spoken, visible)
}

/// Metadata for keyboard navigation inside `AppDeviceMenu` (parallel to [`device_menu_entries`]).
fn device_menu_nav_meta() -> Vec<(Option<String>, String, bool)> {
    let mut rows = vec![(None, "Viewport".to_owned(), false)];
    for device in APP_DEVICE_NAMES {
        rows.push((Some(device.as_str().to_owned()), device.preset().label.to_owned(), true));
    }
    rows.push((None, String::new(), false));
    rows.push((Some("custom".to_owned()), "Custom…".to_owned(), true));
    rows
}

#[allow(clippy::too_many_arguments, reason = "device menu keyboard dispatcher")]
fn handle_device_menu_key<S: 'static>(
    s: &mut S,
    key: &Key,
    prefix: &str,
    menu_key: &str,
    trigger_key: &str,
    viewport: AppViewport,
    access: fn(&mut S) -> &mut AppDeviceMenuState,
    on_viewport: fn(&mut S, AppViewport, &mut Tx),
    tx: &mut Tx,
) -> bool {
    let meta = device_menu_nav_meta();
    let nav_refs: Vec<MenuNav<'_>> = meta.iter().map(|(_, lbl, ok)| MenuNav::new(lbl, !*ok)).collect();
    let st = access(s);
    match st.menu.key(&mut st.layers, key, &nav_refs) {
        MenuKey::Moved => {
            if let Some(idx) = st.menu.highlighted
                && let Some((Some(id), _, _)) = meta.get(idx)
            {
                tx.focus(format!("{menu_key}-{id}"), true);
            }
            true
        }
        MenuKey::Activate(idx) => {
            if let Some((Some(id), _, _)) = meta.get(idx) {
                if id == "custom" {
                    access(s).open_custom(prefix, viewport, tx);
                } else if let Some(device) = AppDevice::parse(id) {
                    let preset = device.preset();
                    access(s).set_menu_open(false, false);
                    on_viewport(s, AppViewport { width: preset.width, height: preset.height }, tx);
                    return_closing_focus(Some(trigger_key), &ClosingFocus::default(), true, tx);
                }
            }
            true
        }
        MenuKey::Closed => {
            return_closing_focus(Some(trigger_key), &ClosingFocus::default(), true, tx);
            true
        }
        MenuKey::Kept => true,
        MenuKey::Ignored => false,
    }
}

/// Renders `AppDeviceMenu` (trigger button, device radio menu, and Custom viewport popover).
#[allow(clippy::too_many_arguments, reason = "explicit Rune state accessors and theme tokens")]
pub fn app_device_menu<S: 'static>(
    prefix: &str,
    frame: &DesignFrame,
    compact: bool,
    state: &AppDeviceMenuState,
    access: fn(&mut S) -> &mut AppDeviceMenuState,
    on_viewport: fn(&mut S, AppViewport, &mut Tx),
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let viewport = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let locked = frame.locked == Some(true);
    let (spoken, visible) = device_button_labels(viewport, compact);
    let trigger_key = format!("{prefix}-trigger");
    let menu_key = format!("{prefix}-menu");
    let custom_prefix = format!("{prefix}-custom");

    let mut trigger_btn = Button::new(trigger_key.clone(), visible.clone())
        .aria_label(spoken)
        .size(ButtonSize::Small)
        .variant(ButtonVariant::Transparent)
        .disabled(locked)
        .reduced(m.reduced)
        .on_press(move |s: &mut S, _tx| {
            let st = access(s);
            let next = !st.menu.open;
            st.set_menu_open(next, false);
        });
    if compact {
        trigger_btn = trigger_btn.icon(&aiden_icons::lucide::MONITOR_SMARTPHONE).icon_only();
    }
    let trigger = menu_trigger(trigger_btn.build(p, t), state.menu.open).on_key({
        let p_trig = prefix.to_owned();
        let m_trig = menu_key.clone();
        let t_trig = trigger_key.clone();
        move |s: &mut S, ev, tx| {
            if locked {
                return false;
            }
            if access(s).menu.open {
                return handle_device_menu_key(
                    s,
                    &ev.key,
                    &p_trig,
                    &m_trig,
                    &t_trig,
                    viewport,
                    access,
                    on_viewport,
                    tx,
                );
            }
            let open_index = match &ev.key {
                Key::Down | Key::Enter => Some(1usize),
                Key::Text(ch) if ch == " " => Some(1usize),
                Key::Up => Some(device_menu_nav_meta().len().saturating_sub(1)),
                _ => None,
            };
            if let Some(idx) = open_index {
                let meta = device_menu_nav_meta();
                let st = access(s);
                st.set_menu_open(true, false);
                st.menu.highlighted = Some(idx);
                if let Some((Some(id), _, _)) = meta.get(idx) {
                    tx.focus(format!("{m_trig}-{id}"), true);
                }
                return true;
            }
            false
        }
    });

    let mut root = el().key(format!("{prefix}-root")).child(trigger);

    if state.menu.open {
        let entries = device_menu_entries(viewport);
        let p_sel = prefix.to_owned();
        let trig_sel = trigger_key.clone();
        let p_key = prefix.to_owned();
        let m_key = menu_key.clone();
        let t_key = trigger_key.clone();
        let menu_el = menu(
            &menu_key,
            &trigger_key,
            &entries,
            state.menu.highlighted,
            MenuHandlers {
                select: std::rc::Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                    if id == "custom" {
                        access(s).open_custom(&p_sel, viewport, tx);
                        return;
                    }
                    if let Some(device) = AppDevice::parse(id) {
                        let preset = device.preset();
                        access(s).set_menu_open(false, false);
                        on_viewport(s, AppViewport { width: preset.width, height: preset.height }, tx);
                        return_closing_focus(Some(&trig_sel), &ClosingFocus::default(), tx.focus_visible(), tx);
                    }
                }),
                highlight: std::rc::Rc::new(move |s: &mut S, row_idx| {
                    access(s).menu.hover(row_idx);
                }),
                dismiss: Box::new(move |s: &mut S, _tx| {
                    access(s).set_menu_open(false, false);
                }),
            },
            m,
            p,
            t,
        )
        .on_key(move |s: &mut S, ev, tx| {
            handle_device_menu_key(s, &ev.key, &p_key, &m_key, &t_key, viewport, access, on_viewport, tx)
        });
        root = root.child(menu_el);
    }

    if let Some(fields) = &state.custom {
        let p_cancel = prefix.to_owned();
        let p_submit = prefix.to_owned();
        let p_dismiss = prefix.to_owned();
        let body = viewport_fields(
            &custom_prefix,
            fields,
            "Apply",
            move |s: &mut S| {
                &mut access(s).custom.get_or_insert_with(|| AppViewportFieldsState::new(APP_DEFAULT_VIEWPORT)).width
            },
            move |s: &mut S| {
                &mut access(s).custom.get_or_insert_with(|| AppViewportFieldsState::new(APP_DEFAULT_VIEWPORT)).height
            },
            move |s: &mut S, on: bool| {
                if let Some(f) = access(s).custom.as_mut() {
                    f.width_focused = on;
                }
            },
            move |s: &mut S, on: bool| {
                if let Some(f) = access(s).custom.as_mut() {
                    f.height_focused = on;
                }
            },
            move |s: &mut S, tx: &mut Tx| {
                let parsed = access(s).custom.as_ref().and_then(AppViewportFieldsState::parsed);
                if let Some(next) = parsed {
                    access(s).close_custom(&p_submit, tx);
                    on_viewport(s, next, tx);
                }
            },
            move |s: &mut S, tx: &mut Tx| {
                access(s).close_custom(&p_cancel, tx);
            },
            m,
            p,
            t,
        );
        let popover = shadows(
            col()
                .key(format!("{prefix}-custom-popover"))
                .role("dialog")
                .label("Custom viewport")
                .radius(RADII.popover)
                .fill(p.popover)
                .padding(12.0)
                .anchored(trigger_key.clone(), Side::Bottom, Align::End, 6.0)
                .raise()
                .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
                    access(s).close_custom(&p_dismiss, tx);
                })
                .child(body),
            p.elevation.popover,
        );
        root = root.child(popup_motion(popover, PopupMotion::Popover(Side::Bottom), m));
    }

    root
}

// ── AppMoreMenu ──────────────────────────────────────────────────────────────

/// Which popover layer is currently open on `AppMoreMenu`.
#[derive(Clone, Debug)]
pub enum AppMoreLayer {
    Custom(Box<AppViewportFieldsState>),
    Trash,
    Adopt,
}

/// Which submenu of `AppMoreMenu` is currently open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppMoreSubmenu {
    AddView,
    Download,
}

/// Header controls folded into `AppMoreMenu` on narrow frames (`frame-actions.tsx`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppMoreFolded {
    pub dark: bool,
    /// `(format_id, label)` download format entries; when non-empty, renders a `Download` submenu.
    pub download_formats: Vec<(String, String)>,
}

/// State of [`app_more_menu`] (`AppMoreMenu`).
#[derive(Clone, Debug, Default)]
pub struct AppMoreMenuState {
    pub menu: MenuState,
    pub open_sub: Option<AppMoreSubmenu>,
    pub sub_menu: MenuState,
    pub layer: Option<AppMoreLayer>,
    /// A confirmed Trash or Adopt hands focus to the canvas, not back to the opener.
    pub confirmed: bool,
    /// Who opened Adopt, kept across programmatic close (`adoptState` already `None`).
    pub adopt_opener: Option<AdoptOpener>,
    /// Last `AdoptState::focus` counter we acted on.
    pub last_focus_request: Option<u64>,
    pub layers: LayerStack,
    /// Last global press coordinates observed while the Adopt popover was open (to ignore clicks on the header Adopt button).
    last_press_point: Option<[f32; 2]>,
    /// Fallback text edit buffer (unused unless needed by total accessor).
    fallback_edit: TextEdit,
}

impl AppMoreMenuState {
    /// Creates a closed More menu state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Closes any open submenu inside `AppMoreMenu`.
    pub fn close_sub(&mut self) {
        self.open_sub = None;
        self.sub_menu.set_open(&mut self.layers, false, false);
    }

    /// Opens `sub` submenu, optionally highlighting and focusing `first_item_key`.
    pub fn open_submenu(&mut self, sub: AppMoreSubmenu, first_item_key: Option<String>, tx: &mut Tx) {
        self.open_sub = Some(sub);
        self.sub_menu.set_open(&mut self.layers, true, first_item_key.is_some());
        if let Some(key) = first_item_key {
            tx.focus(key, true);
        }
    }

    /// Applies [`AdoptSideEffects`] from [`crate::app_actions::app_adopt::AppAdoptController`] to
    /// this menu controller and synchronizes Adopt popover focus (`onConfirmed` + `focusCanvas` + `sync_adopt`).
    #[allow(clippy::too_many_arguments, reason = "explicit Adopt effect and Rune focus routing")]
    pub fn apply_adopt_effects(
        &mut self,
        prefix: &str,
        frame_id: &str,
        effects: &AdoptSideEffects,
        adopt_state: Option<&AdoptState>,
        header_connected: bool,
        canvas_region_key: Option<&str>,
        tx: &mut Tx,
    ) {
        if effects.confirmed {
            self.confirmed = true;
        }
        let popover_key = format!("{prefix}-popover");
        let focused_elsewhere = tx.focused().is_some() && !tx.focus_within(&popover_key);
        if let Some(unless_moved) = effects.focus_canvas_unless_moved
            && (!unless_moved || !focused_elsewhere)
            && let Some(canvas_key) = canvas_region_key
        {
            tx.focus(canvas_key.to_owned(), false);
        }
        let focus_moved_away = focused_elsewhere && !effects.confirmed;
        self.sync_adopt(prefix, frame_id, adopt_state, header_connected, focus_moved_away, tx);
    }

    /// Synchronizes `layer` and `adopt_opener` with the frame's current `AdoptState`, mirroring
    /// `AppMoreMenu`'s layout effects (S351, Round 5, S336).
    pub fn sync_adopt(
        &mut self,
        prefix: &str,
        frame_id: &str,
        adopt_state: Option<&AdoptState>,
        header_connected: bool,
        focus_moved_away: bool,
        tx: &mut Tx,
    ) {
        let own = adopt_state.filter(|st| st.frame_id == frame_id);
        let was_adopt_open =
            matches!(self.layer, Some(AppMoreLayer::Adopt)) || self.adopt_opener == Some(AdoptOpener::Header);
        if let Some(own) = own {
            self.adopt_opener = Some(own.opener);
            if own.opener == AdoptOpener::Header {
                self.menu.set_open(&mut self.layers, false, false);
                self.close_sub();
                if !matches!(self.layer, Some(AppMoreLayer::Adopt)) {
                    self.layer = Some(AppMoreLayer::Adopt);
                    tx.focus(format!("{prefix}-cancel"), false);
                }
            }
            if own.focus.is_some() && own.focus != self.last_focus_request {
                self.last_focus_request = own.focus;
                if self.is_adopt_open(frame_id, adopt_state) {
                    tx.focus(format!("{prefix}-cancel"), false);
                }
            }
        } else {
            self.last_focus_request = None;
            let closed_adopt = matches!(self.layer, Some(AppMoreLayer::Adopt));
            if closed_adopt {
                self.layer = None;
            }
            if closed_adopt || (was_adopt_open && self.adopt_opener.is_some()) {
                self.finish_popover_close(prefix, adopt_state, header_connected, focus_moved_away, tx);
            }
        }
    }

    /// Whether the Adopt popover is currently showing for `frame_id`.
    pub fn is_adopt_open(&self, frame_id: &str, adopt_state: Option<&AdoptState>) -> bool {
        let Some(own) = adopt_state.filter(|st| st.frame_id == frame_id) else {
            return false;
        };
        own.opener == AdoptOpener::Header || matches!(self.layer, Some(AppMoreLayer::Adopt))
    }

    /// Consumes `confirmed` and `adopt_opener` flags first, then returns focus to the appropriate
    /// control (header Adopt button if connected, else More trigger), unless focus moved away,
    /// confirmed, or another frame's Adopt dialog is open.
    pub fn finish_popover_close(
        &mut self,
        prefix: &str,
        latest_adopt_state: Option<&AdoptState>,
        header_connected: bool,
        focus_moved_away: bool,
        tx: &mut Tx,
    ) {
        let was_confirmed = std::mem::take(&mut self.confirmed);
        let opener = self.adopt_opener.take();
        self.last_press_point = None;
        if focus_moved_away || was_confirmed || latest_adopt_state.is_some() {
            return;
        }
        let target = if opener == Some(AdoptOpener::Header) && header_connected {
            format!("{prefix}-header-adopt")
        } else {
            format!("{prefix}-trigger")
        };
        return_closing_focus(Some(&target), &ClosingFocus::default(), tx.focus_visible(), tx);
    }

    /// Opens the Custom view popover after closing the menu, focusing Width.
    pub fn open_custom(&mut self, prefix: &str, initial: AppViewport, tx: &mut Tx) {
        self.menu.set_open(&mut self.layers, false, false);
        self.close_sub();
        self.layer = Some(AppMoreLayer::Custom(Box::new(AppViewportFieldsState::new(initial))));
        tx.focus(ViewportFieldKeys::new(&format!("{prefix}-custom")).width, false);
    }

    /// Opens the Trash alertdialog after closing the menu, focusing Cancel.
    pub fn open_trash(&mut self, prefix: &str, tx: &mut Tx) {
        self.menu.set_open(&mut self.layers, false, false);
        self.close_sub();
        self.layer = Some(AppMoreLayer::Trash);
        tx.focus(format!("{prefix}-cancel"), false);
    }

    /// Opens the Adopt alertdialog from the More menu, focusing Cancel.
    pub fn open_adopt_from_menu(&mut self, prefix: &str, tx: &mut Tx) {
        self.menu.set_open(&mut self.layers, false, false);
        self.close_sub();
        self.adopt_opener = Some(AdoptOpener::Menu);
        self.layer = Some(AppMoreLayer::Adopt);
        tx.focus(format!("{prefix}-cancel"), false);
    }
}

/// Optional features shown on `AppMoreMenu`.
#[derive(Clone, Debug, Default)]
pub struct AppMoreOptions {
    pub platform: KeyboardPlatform,
    pub compact: bool,
    pub has_check_consistency: bool,
    pub has_explore: bool,
    pub has_toggle_ready: bool,
    pub has_reconfirm_ready: bool,
    pub has_handoff_pr: bool,
    pub ready_status: Option<ReadyForDevStatus>,
    pub has_adopt: bool,
    pub direction: Option<AppDirectionInfo>,
    /// Key of the composer text input if a composer is currently mounted on screen (for Explore / Ask Aiden).
    pub composer_input_key: Option<String>,
    /// Header controls folded into More on narrow frames (`Dark` checkbox and optional `Download` submenu).
    pub folded: Option<AppMoreFolded>,
}

/// Actions dispatched by [`app_more_menu`] to its parent state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppMoreAction {
    ToggleDark,
    Download { format: String },
    AddView(AppViewSize),
    Duplicate,
    Trash,
    Remove,
    CheckConsistency,
    Explore,
    ToggleReady,
    ReconfirmReady,
    HandoffPr,
    AdoptLocked { frame_id: String },
    OpenAdopt { opener: AdoptOpener },
    ConfirmAdopt,
    AskAidenToAdopt,
    CloseAdopt,
}

/// Outcome returned by the parent handler for actions that steer focus (`Explore`, `OpenAdopt`, `AskAidenToAdopt`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppMoreActionOutcome {
    /// For `OpenAdopt`: whether a dialog opened or took focus.
    pub opened: bool,
    /// For `Explore` / `HandoffPr` / `AskAidenToAdopt`: whether focus should move to the composer.
    pub to_composer: bool,
}

/// Item metadata for `AppMoreMenu`'s top-level menu rows, matching TS order and keyboard reachability.
#[derive(Clone, Debug)]
struct MoreRow {
    id: String,
    label: String,
    sublabel: Option<String>,
    detail: Option<String>,
    shortcut: Option<String>,
    role: &'static str,
    checked: Option<bool>,
    tone: MenuTone,
    /// Truly disabled (not focusable / skipped by arrow keys).
    disabled: bool,
    /// `aria-disabled` while remaining reachable by arrow keys (m4: locked Adopt item).
    aria_disabled: bool,
    submenu: Option<AppMoreSubmenu>,
    separator_before: bool,
}

fn more_rows(frame: &DesignFrame, options: &AppMoreOptions) -> Vec<MoreRow> {
    let locked = frame.locked == Some(true);
    let mut rows = Vec::new();
    let has_folded = options.folded.is_some();
    if let Some(folded) = &options.folded {
        rows.push(MoreRow {
            id: "toggle-dark".to_owned(),
            label: "Dark".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitemcheckbox",
            checked: Some(folded.dark),
            tone: MenuTone::Default,
            disabled: false,
            aria_disabled: false,
            submenu: None,
            separator_before: false,
        });
        if !folded.download_formats.is_empty() {
            rows.push(MoreRow {
                id: "download".to_owned(),
                label: "Download".to_owned(),
                sublabel: None,
                detail: None,
                shortcut: None,
                role: "menuitem",
                checked: None,
                tone: MenuTone::Default,
                disabled: false,
                aria_disabled: false,
                submenu: Some(AppMoreSubmenu::Download),
                separator_before: false,
            });
        }
    }
    rows.push(MoreRow {
        id: "add-view".to_owned(),
        label: "Add view at width".to_owned(),
        sublabel: None,
        detail: None,
        shortcut: None,
        role: "menuitem",
        checked: None,
        tone: MenuTone::Default,
        disabled: locked,
        aria_disabled: false,
        submenu: Some(AppMoreSubmenu::AddView),
        separator_before: has_folded,
    });
    if options.has_check_consistency {
        rows.push(MoreRow {
            id: "check-consistency".to_owned(),
            label: "Check consistency".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitem",
            checked: None,
            tone: MenuTone::Default,
            disabled: false,
            aria_disabled: false,
            submenu: None,
            separator_before: false,
        });
    }
    if options.has_explore {
        rows.push(MoreRow {
            id: "explore".to_owned(),
            label: "Explore 3 directions".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitem",
            checked: None,
            tone: MenuTone::Default,
            disabled: false,
            aria_disabled: false,
            submenu: None,
            separator_before: false,
        });
    }
    let ready_sep = options.has_toggle_ready || options.has_handoff_pr;
    if options.has_toggle_ready {
        let checked =
            matches!(options.ready_status, Some(ReadyForDevStatus::Ready { .. } | ReadyForDevStatus::Stale { .. }));
        rows.push(MoreRow {
            id: "toggle-ready".to_owned(),
            label: "Ready for dev".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitemcheckbox",
            checked: Some(checked),
            tone: MenuTone::Default,
            disabled: locked,
            aria_disabled: false,
            submenu: None,
            separator_before: ready_sep,
        });
    }
    if options.has_reconfirm_ready && matches!(options.ready_status, Some(ReadyForDevStatus::Stale { .. })) {
        rows.push(MoreRow {
            id: "reconfirm-ready".to_owned(),
            label: "Re-confirm ready for dev".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitem",
            checked: None,
            tone: MenuTone::Default,
            disabled: locked,
            aria_disabled: false,
            submenu: None,
            separator_before: false,
        });
    }
    if options.has_handoff_pr {
        rows.push(MoreRow {
            id: "handoff-pr".to_owned(),
            label: "Implement & open PR".to_owned(),
            sublabel: None,
            detail: None,
            shortcut: None,
            role: "menuitem",
            checked: None,
            tone: MenuTone::Default,
            disabled: false,
            aria_disabled: false,
            submenu: None,
            separator_before: !options.has_toggle_ready && ready_sep,
        });
    }
    if options.has_adopt
        && let Some(dir) = &options.direction
    {
        rows.push(MoreRow {
            id: "adopt".to_owned(),
            label: format!("Adopt v{}…", dir.n),
            sublabel: dir.locked.then(|| ADOPT_LOCKED_REASON.to_owned()),
            detail: None,
            shortcut: None,
            role: "menuitem",
            checked: None,
            tone: MenuTone::Default,
            disabled: false,
            aria_disabled: dir.locked,
            submenu: None,
            separator_before: false,
        });
    }
    let dup_pretty = pretty_accelerator_for_platform(Some("Command+D"), options.platform);
    let dup_aria = aria_key_shortcut_for_platform(Some("Command+D"), options.platform);
    rows.push(MoreRow {
        id: "duplicate".to_owned(),
        label: "Duplicate page as variant".to_owned(),
        sublabel: None,
        detail: (!dup_pretty.is_empty()).then_some(dup_pretty),
        shortcut: dup_aria,
        role: "menuitem",
        checked: None,
        tone: MenuTone::Default,
        disabled: locked,
        aria_disabled: false,
        submenu: None,
        separator_before: false,
    });
    rows.push(MoreRow {
        id: "trash".to_owned(),
        label: "Move page file to Trash…".to_owned(),
        sublabel: None,
        detail: None,
        shortcut: None,
        role: "menuitem",
        checked: None,
        tone: MenuTone::StatusRed,
        disabled: locked,
        aria_disabled: false,
        submenu: None,
        separator_before: false,
    });
    let bs_pretty = pretty_accelerator_for_platform(Some("Backspace"), options.platform);
    rows.push(MoreRow {
        id: "remove".to_owned(),
        label: "Remove from canvas".to_owned(),
        sublabel: None,
        detail: (!bs_pretty.is_empty()).then_some(bs_pretty),
        shortcut: Some("Backspace".to_owned()),
        role: "menuitem",
        checked: None,
        tone: MenuTone::Default,
        disabled: locked,
        aria_disabled: false,
        submenu: None,
        separator_before: true,
    });
    rows
}

fn shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}

/// Renders the optional header Adopt button + `AppMoreMenu` trigger, dropdown menu, submenu, and
/// shared popover (Custom / Trash / Adopt alertdialog).
#[allow(clippy::too_many_arguments, reason = "mirrors AppMoreMenu props plus Rune tokens")]
pub fn app_more_menu<S: 'static>(
    prefix: &str,
    frame: &DesignFrame,
    options: &AppMoreOptions,
    state: &AppMoreMenuState,
    adopt_state: Option<&AdoptState>,
    access: fn(&mut S) -> &mut AppMoreMenuState,
    on_action: fn(&mut S, AppMoreAction, &mut Tx) -> AppMoreActionOutcome,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let name = if frame.title.is_empty() { "frame" } else { frame.title.as_str() };
    let trigger_key = format!("{prefix}-trigger");
    let header_key = format!("{prefix}-header-adopt");
    let header_connected = options.direction.is_some() && !options.compact;
    let own_adopt = adopt_state.filter(|st| st.frame_id == frame.id);
    let adopt_open = state.is_adopt_open(&frame.id, adopt_state);
    let route = frame.route.as_deref().unwrap_or("/").to_owned();
    let viewport = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let frame_id = frame.id.clone();

    let mut header_row = row().key(format!("{prefix}-bar")).items_center().gap(8.0);

    // Optional header Adopt button (placed to the left of More, matching TS layout).
    if let Some(dir) = &options.direction
        && !options.compact
    {
        let p_hdr = prefix.to_owned();
        let hdr_locked = dir.locked;
        let fid_hdr = frame_id.clone();
        header_row = header_row.child(
            Button::new(header_key.clone(), "Adopt")
                .aria_label(format!("Adopt v{} into {}", dir.n, dir.original_route))
                .size(ButtonSize::Small)
                .variant(ButtonVariant::Muted)
                .reduced(m.reduced)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    if hdr_locked {
                        dispatch_plain_action(
                            s,
                            AppMoreAction::AdoptLocked { frame_id: fid_hdr.clone() },
                            on_action,
                            tx,
                        );
                        return;
                    }
                    let outcome = on_action(s, AppMoreAction::OpenAdopt { opener: AdoptOpener::Header }, tx);
                    if outcome.opened {
                        let st = access(s);
                        st.menu.set_open(&mut st.layers, false, false);
                        st.close_sub();
                        st.adopt_opener = Some(AdoptOpener::Header);
                        st.layer = Some(AppMoreLayer::Adopt);
                        tx.focus(format!("{p_hdr}-cancel"), false);
                    }
                })
                .build(p, t),
        );
    }

    // More trigger button.
    let trigger = menu_trigger(
        Button::new(trigger_key.clone(), "")
            .aria_label(format!("More actions for {name}"))
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .size(ButtonSize::Small)
            .variant(ButtonVariant::Transparent)
            .reduced(m.reduced)
            .on_press(move |s: &mut S, _tx| {
                let st = access(s);
                let next = !st.menu.open;
                st.menu.set_open(&mut st.layers, next, false);
                if !next {
                    st.close_sub();
                }
            })
            .build(p, t),
        state.menu.open,
    );
    header_row = header_row.child(trigger);

    let mut root = el().key(format!("{prefix}-root")).child(header_row);

    // Top-level More dropdown menu.
    if state.menu.open {
        let rows = more_rows(frame, options);
        let nav_owned: Vec<(String, String, bool, bool, Option<AppMoreSubmenu>)> =
            rows.iter().map(|r| (r.id.clone(), r.label.clone(), r.disabled, r.aria_disabled, r.submenu)).collect();

        let p_key = prefix.to_owned();
        let t_key_dismiss = trigger_key.clone();
        let fid_key = frame_id.clone();
        let composer_key_menu = options.composer_input_key.clone();
        let menu_key = format!("{prefix}-menu");
        let download_formats_key = options.folded.as_ref().map(|f| f.download_formats.clone()).unwrap_or_default();

        let mut menu_col = col()
            .key(menu_key.clone())
            .role("menu")
            .min_w(224.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(4.0)
            .anchored(trigger_key.clone(), Side::Bottom, Align::End, 6.0)
            .raise()
            .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
                let st = access(s);
                st.menu.set_open(&mut st.layers, false, false);
                st.close_sub();
                return_closing_focus(Some(&t_key_dismiss), &ClosingFocus::default(), tx.focus_visible(), tx);
            })
            .on_key({
                let menu_key = menu_key.clone();
                let trigger_key = trigger_key.clone();
                let p_key = p_key.clone();
                let fid_key = fid_key.clone();
                let composer_key = composer_key_menu.clone();
                let dl_formats = download_formats_key.clone();
                move |s: &mut S, ev, tx| {
                    if ev.key == Key::Right {
                        // The row with focus, which a pointer or assistive tech can move without the arrows.
                        let focused = tx
                            .focused()
                            .and_then(|key| nav_owned.iter().position(|(id, ..)| key == format!("{menu_key}-{id}")));
                        let hi = focused.or(access(s).menu.highlighted);
                        if let Some(idx) = hi
                            && let Some((_, _, dis, _, Some(sub))) = nav_owned.get(idx)
                            && !dis
                        {
                            let first_key = first_submenu_item_key(&p_key, *sub, &dl_formats);
                            access(s).open_submenu(*sub, first_key, tx);
                            return true;
                        }
                        return false;
                    }
                    let nav_refs: Vec<MenuNav<'_>> =
                        nav_owned.iter().map(|(_, lbl, dis, _, _)| MenuNav::new(lbl, *dis)).collect();
                    let st = access(s);
                    let res = st.menu.key(&mut st.layers, &ev.key, &nav_refs);
                    match res {
                        MenuKey::Moved => {
                            st.close_sub();
                            if let Some(idx) = st.menu.highlighted
                                && let Some((id, _, _, _, _)) = nav_owned.get(idx)
                            {
                                tx.focus(format!("{menu_key}-{id}"), true);
                            }
                            true
                        }
                        MenuKey::Activate(idx) => {
                            if let Some((id, _, _, aria_dis, submenu)) = nav_owned.get(idx) {
                                if *aria_dis && id == "adopt" {
                                    // Keep the menu open and announce locked reason via toast.
                                    let st = access(s);
                                    st.menu.set_open(&mut st.layers, true, false);
                                    st.menu.highlighted = Some(idx);
                                    tx.focus(format!("{menu_key}-{id}"), true);
                                    dispatch_plain_action(
                                        s,
                                        AppMoreAction::AdoptLocked { frame_id: fid_key.clone() },
                                        on_action,
                                        tx,
                                    );
                                    return true;
                                }
                                if let Some(sub) = *submenu {
                                    let first_key = first_submenu_item_key(&p_key, sub, &dl_formats);
                                    let st = access(s);
                                    st.menu.set_open(&mut st.layers, true, false);
                                    st.menu.highlighted = Some(idx);
                                    st.open_submenu(sub, first_key, tx);
                                    return true;
                                }
                                activate_more_item(
                                    s,
                                    id,
                                    &p_key,
                                    &trigger_key,
                                    composer_key.as_deref(),
                                    access,
                                    on_action,
                                    tx,
                                );
                            }
                            true
                        }
                        MenuKey::Closed => {
                            st.close_sub();
                            return_closing_focus(Some(&trigger_key), &ClosingFocus::default(), true, tx);
                            true
                        }
                        MenuKey::Kept => true,
                        MenuKey::Ignored => false,
                    }
                }
            });
        menu_col = shadows(menu_col, p.elevation.popover);

        for (idx, item) in rows.iter().enumerate() {
            if item.separator_before {
                menu_col = menu_col.child(el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator));
            }
            let sub_is_open = item.submenu.is_some() && state.open_sub == item.submenu;
            let lit = (state.menu.highlighted == Some(idx) && !item.disabled) || sub_is_open;
            let red = item.tone != MenuTone::Default;
            let rest_ink = match item.tone {
                MenuTone::Default => p.text,
                MenuTone::Red => p.support[0].fill,
                MenuTone::StatusRed => p.status(Tone::Red).ink,
            };
            let (fill, ink) = match (lit, red) {
                (true, false) => (p.fill_accent.rest, p.fill_accent.foreground),
                (true, true) => (p.fill_danger.rest, p.fill_danger.foreground),
                (false, _) => (aiden_ui::pal::CLEAR, rest_ink),
            };
            let accessible_name = match &item.sublabel {
                Some(sub) => format!("{} {sub}", item.label),
                None => item.label.clone(),
            };
            let mut row_el = row()
                .key(format!("{menu_key}-{}", item.id))
                .role(item.role)
                .label(accessible_name)
                .focusable(!item.disabled)
                .no_focus_ring()
                .items_center()
                .gap(8.0)
                .min_h(28.0)
                .pr(8.0)
                .pl(if item.checked.is_some() { 28.0 } else { 8.0 })
                .py(4.0)
                .radius(RADII.menu)
                .fill(fill);
            if let Some(checked) = item.checked {
                row_el = row_el.checked(checked);
                if checked {
                    row_el = row_el.child(
                        el().absolute(8.0, 0.0)
                            .h_full()
                            .items_center()
                            .child(icon(&aiden_icons::lucide::CHECK, 14.0).color(ink)),
                    );
                }
            }
            if let Some(shortcut) = &item.shortcut {
                row_el = row_el.shortcut_hint(shortcut.clone());
            }
            if let Some(sub) = &item.sublabel {
                row_el = row_el.child(
                    col()
                        .min_w(0.0)
                        .child(text(item.label.clone()).font(t.regular).color(ink))
                        .child(text(sub.clone()).font(t.small).color(if lit { ink } else { p.text3 })),
                );
            } else if let Some(detail) = &item.detail {
                row_el = row_el
                    .child(text(item.label.clone()).font(t.regular).color(ink).grow(1.0).min_w(0.0))
                    .child(text(detail.clone()).font(t.small).color(if lit { ink } else { p.text3 }).ml(16.0));
            } else {
                row_el = row_el.child(text(item.label.clone()).font(t.regular).color(ink));
            }
            if item.submenu.is_some() {
                row_el = row_el
                    .has_popup(HasPopup::Menu)
                    .expanded(sub_is_open)
                    .child(el().grow(1.0))
                    .child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0).color(if lit { ink } else { p.text3 }));
            }
            if item.disabled {
                row_el = row_el.opacity(DISABLED_OPACITY).disabled(true);
            } else if item.aria_disabled {
                let fid_press = frame_id.clone();
                row_el = row_el
                    .aria_disabled(true)
                    // Its press says why the action is refused.
                    .aria_disabled_pressable(true)
                    .opacity(DISABLED_OPACITY)
                    .on_hover_change(move |s: &mut S, inside: bool, _| {
                        let st = access(s);
                        st.menu.hover(inside.then_some(idx));
                        if inside {
                            st.close_sub();
                        }
                    })
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        dispatch_plain_action(
                            s,
                            AppMoreAction::AdoptLocked { frame_id: fid_press.clone() },
                            on_action,
                            tx,
                        );
                    });
            } else if let Some(sub) = item.submenu {
                row_el = row_el
                    .on_hover_change(move |s: &mut S, inside: bool, tx| {
                        let st = access(s);
                        st.menu.hover(inside.then_some(idx));
                        if inside {
                            st.open_submenu(sub, None, tx);
                        }
                    })
                    .on_press(move |s: &mut S, tx: &mut Tx| access(s).open_submenu(sub, None, tx));
            } else {
                let id_press = item.id.clone();
                let p_press = prefix.to_owned();
                let trig_press = trigger_key.clone();
                let comp_press = options.composer_input_key.clone();
                row_el = row_el
                    .on_hover_change(move |s: &mut S, inside: bool, _| {
                        let st = access(s);
                        st.menu.hover(inside.then_some(idx));
                        if inside {
                            st.close_sub();
                        }
                    })
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        activate_more_item(
                            s,
                            &id_press,
                            &p_press,
                            &trig_press,
                            comp_press.as_deref(),
                            access,
                            on_action,
                            tx,
                        );
                    });
            }
            menu_col = menu_col.child(row_el);
        }

        // Open submenu anchored to the right of its parent sub-trigger (inside menu_col's modal scope).
        if let Some(sub) = state.open_sub {
            let sub_el = render_more_submenu(
                prefix,
                &menu_key,
                &trigger_key,
                sub,
                viewport,
                &download_formats_key,
                state,
                access,
                on_action,
                m,
                p,
                t,
            );
            menu_col = menu_col.child(sub_el);
        }

        root = root.child(popup_motion(menu_col, PopupMotion::Popover(Side::Bottom), m));
    }

    // Shared popover: Adopt alertdialog / Custom view dialog / Trash alertdialog.
    enum ActivePopover<'a> {
        Adopt(&'a AdoptState),
        Custom(&'a AppViewportFieldsState),
        Trash,
    }
    let active = if adopt_open {
        own_adopt.map(ActivePopover::Adopt)
    } else {
        match &state.layer {
            Some(AppMoreLayer::Custom(fields)) => Some(ActivePopover::Custom(fields.as_ref())),
            Some(AppMoreLayer::Trash) => Some(ActivePopover::Trash),
            Some(AppMoreLayer::Adopt) | None => None,
        }
    };

    if let Some(active) = active {
        let anchor_key = match active {
            ActivePopover::Adopt(st) if st.opener == AdoptOpener::Header && header_connected => header_key.clone(),
            _ => trigger_key.clone(),
        };
        let title_key = format!("{prefix}-adopt-title");
        let live_key = format!("{prefix}-live-text");
        let cancel_key = format!("{prefix}-cancel");

        let (role, aria_label, labelled_by, described_by, width_opt, body_el) = match active {
            ActivePopover::Adopt(st) => {
                let plan = match &st.status {
                    AdoptStatus::Ready { plan, .. } | AdoptStatus::Adopting { plan } => Some(plan),
                    AdoptStatus::Checking | AdoptStatus::Refused { .. } => None,
                };
                let orig_route = plan
                    .and_then(|pl| (!pl.original.route.is_empty()).then_some(pl.original.route.as_str()))
                    .or_else(|| options.direction.as_ref().map(|d| d.original_route.as_str()));
                let heading =
                    adopt_title(plan.map(|pl| pl.n).or_else(|| options.direction.as_ref().map(|d| d.n)), orig_route);

                let p_cancel = prefix.to_owned();
                let p_confirm = prefix.to_owned();
                let p_ask = prefix.to_owned();
                let comp_ask = options.composer_input_key.clone();
                let hdr_conn_cancel = header_connected;
                let hdr_conn_ask = header_connected;

                let mut actions = row().justify_end().gap(8.0).child(
                    Button::new(cancel_key.clone(), "Cancel")
                        .size(ButtonSize::Small)
                        .variant(ButtonVariant::Muted)
                        .reduced(m.reduced)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            dispatch_plain_action(s, AppMoreAction::CloseAdopt, on_action, tx);
                            let st = access(s);
                            st.layer = None;
                            st.finish_popover_close(&p_cancel, None, hdr_conn_cancel, false, tx);
                        })
                        .build(p, t),
                );
                match &st.status {
                    AdoptStatus::Refused { error, .. } if adopt_asks_aiden(*error) => {
                        actions = actions.child(
                            Button::new(format!("{prefix}-ask-aiden"), "Ask Aiden to adopt")
                                .size(ButtonSize::Small)
                                .variant(ButtonVariant::Filled)
                                .reduced(m.reduced)
                                .on_press(move |s: &mut S, tx: &mut Tx| {
                                    let outcome = on_action(s, AppMoreAction::AskAidenToAdopt, tx);
                                    let moved = outcome.to_composer
                                        && comp_ask.as_deref().is_some_and(|k| {
                                            tx.focus(k.to_owned(), false);
                                            true
                                        });
                                    let st = access(s);
                                    st.layer = None;
                                    st.finish_popover_close(&p_ask, None, hdr_conn_ask, moved, tx);
                                })
                                .build(p, t),
                        );
                    }
                    AdoptStatus::Ready { plan, .. } | AdoptStatus::Adopting { plan } => {
                        let adopting = matches!(st.status, AdoptStatus::Adopting { .. });
                        let label = if adopting { "Adopting…".to_owned() } else { format!("Adopt v{}", plan.n) };
                        actions = actions.child(
                            Button::new(format!("{prefix}-adopt-confirm"), label)
                                .size(ButtonSize::Small)
                                .variant(ButtonVariant::Filled)
                                .disabled(adopting)
                                .reduced(m.reduced)
                                .on_press(move |s: &mut S, tx: &mut Tx| {
                                    dispatch_plain_action(s, AppMoreAction::ConfirmAdopt, on_action, tx);
                                    // Focus stays on Cancel while confirm button turns into disabled "Adopting…".
                                    if matches!(access(s).layer, Some(AppMoreLayer::Adopt)) {
                                        tx.focus(format!("{p_confirm}-cancel"), false);
                                    }
                                })
                                .build(p, t),
                        );
                    }
                    AdoptStatus::Checking | AdoptStatus::Refused { .. } => {}
                }

                // Single polite live region mounted across Checking -> Ready -> Changed -> Refused.
                let mut live_region = col().key(live_key.clone()).live_region(LiveRegion::Polite).gap(8.0);
                match &st.status {
                    AdoptStatus::Checking => {
                        live_region =
                            live_region.child(text("Checking the page files…").font(t.regular).color(p.text2).wrap());
                    }
                    AdoptStatus::Refused { error, at } => {
                        let msg = adopt_message(*error, &at.clone().unwrap_or_default());
                        live_region = live_region.child(text(msg).font(t.regular).color(p.text).wrap());
                    }
                    AdoptStatus::Ready { plan, changed } => {
                        live_region = append_adopt_plan_rows(live_region, plan, *changed, orig_route, p, t);
                    }
                    AdoptStatus::Adopting { plan } => {
                        live_region = append_adopt_plan_rows(live_region, plan, false, orig_route, p, t);
                    }
                }

                let body = col()
                    .key(format!("{prefix}-adopt-body"))
                    .gap(12.0)
                    .child(
                        text(heading.clone())
                            .key(title_key.clone())
                            .role("heading")
                            .level(2)
                            .font(t.heading2)
                            .color(p.text)
                            .wrap(),
                    )
                    .child(live_region)
                    .child(actions);

                ("alertdialog", Some(heading), Some(title_key), Some(live_key), Some(320.0), body)
            }
            ActivePopover::Custom(fields) => {
                let p_sub = prefix.to_owned();
                let p_can = prefix.to_owned();
                let body = viewport_fields(
                    &format!("{prefix}-custom"),
                    fields,
                    "Add view",
                    move |s: &mut S| {
                        let st = access(s);
                        if let Some(AppMoreLayer::Custom(f)) = st.layer.as_mut() {
                            &mut f.width
                        } else {
                            &mut st.fallback_edit
                        }
                    },
                    move |s: &mut S| {
                        let st = access(s);
                        if let Some(AppMoreLayer::Custom(f)) = st.layer.as_mut() {
                            &mut f.height
                        } else {
                            &mut st.fallback_edit
                        }
                    },
                    move |s: &mut S, on: bool| {
                        if let Some(AppMoreLayer::Custom(f)) = access(s).layer.as_mut() {
                            f.width_focused = on;
                        }
                    },
                    move |s: &mut S, on: bool| {
                        if let Some(AppMoreLayer::Custom(f)) = access(s).layer.as_mut() {
                            f.height_focused = on;
                        }
                    },
                    move |s: &mut S, tx: &mut Tx| {
                        let parsed = match &access(s).layer {
                            Some(AppMoreLayer::Custom(f)) => f.parsed(),
                            _ => None,
                        };
                        if let Some(size) = parsed {
                            let st = access(s);
                            st.layer = None;
                            st.finish_popover_close(&p_sub, None, false, false, tx);
                            dispatch_plain_action(s, AppMoreAction::AddView(AppViewSize::Custom(size)), on_action, tx);
                        }
                    },
                    move |s: &mut S, tx: &mut Tx| {
                        let st = access(s);
                        st.layer = None;
                        st.finish_popover_close(&p_can, None, false, false, tx);
                    },
                    m,
                    p,
                    t,
                );
                ("dialog", Some("Add view at width".to_owned()), None, None, None, body)
            }
            ActivePopover::Trash => {
                let p_can = prefix.to_owned();
                let p_tr = prefix.to_owned();
                let body = col()
                    .key(format!("{prefix}-trash-body"))
                    .gap(12.0)
                    .child(
                        text(format!(
                            "The file that serves {route} goes to the Trash, and its frames leave the canvas. You can undo this."
                        ))
                        .key(live_key.clone())
                        .font(t.regular)
                        .color(p.text)
                        .wrap(),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap(8.0)
                            .child(
                                Button::new(cancel_key.clone(), "Cancel")
                                    .size(ButtonSize::Small)
                                    .variant(ButtonVariant::Muted)
                                    .reduced(m.reduced)
                                    .on_press(move |s: &mut S, tx: &mut Tx| {
                                        let st = access(s);
                                        st.layer = None;
                                        st.finish_popover_close(&p_can, None, false, false, tx);
                                    })
                                    .build(p, t),
                            )
                            .child(
                                Button::new(format!("{prefix}-trash-confirm"), "Move to Trash")
                                    .size(ButtonSize::Small)
                                    .variant(ButtonVariant::Destructive)
                                    .reduced(m.reduced)
                                    .on_press(move |s: &mut S, tx: &mut Tx| {
                                        let st = access(s);
                                        st.confirmed = true;
                                        st.layer = None;
                                        st.finish_popover_close(&p_tr, None, false, false, tx);
                                        dispatch_plain_action(s, AppMoreAction::Trash, on_action, tx);
                                    })
                                    .build(p, t),
                            ),
                    );
                ("alertdialog", Some("Move page file to Trash".to_owned()), None, Some(live_key), Some(288.0), body)
            }
        };

        let is_adopt = matches!(active, ActivePopover::Adopt(_));
        let p_dismiss = prefix.to_owned();
        let hdr_conn_dismiss = header_connected;
        let mut pop = col()
            .key(format!("{prefix}-popover"))
            .role(role)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(12.0)
            .anchored(anchor_key, Side::Bottom, Align::End, 6.0)
            .raise()
            .on_key({
                let p_esc = prefix.to_owned();
                move |s: &mut S, ev, tx| {
                    if ev.key == Key::Escape {
                        if is_adopt {
                            dispatch_plain_action(s, AppMoreAction::CloseAdopt, on_action, tx);
                        }
                        let st = access(s);
                        st.layer = None;
                        st.finish_popover_close(&p_esc, None, hdr_conn_dismiss, false, tx);
                        return true;
                    }
                    false
                }
            })
            .child(body_el);
        if is_adopt {
            let hdr_key_dismiss = header_key.clone();
            let cancel_key_dismiss = cancel_key.clone();
            pop = pop
                .on_any_press(move |s: &mut S, btn: PointerButton, ev, _tx| {
                    if btn == PointerButton::Primary {
                        access(s).last_press_point = Some([ev.window_x, ev.window_y]);
                    }
                })
                .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
                    let pt = access(s).last_press_point.take();
                    if !tx.by_keys()
                        && hdr_conn_dismiss
                        && let Some([px, py]) = pt
                    {
                        let p_cb = p_dismiss.clone();
                        let cancel_cb = cancel_key_dismiss.clone();
                        tx.read_layout(hdr_key_dismiss.clone(), move |s: &mut S, rect, tx| {
                            let hit_header =
                                rect.is_some_and(|[x, y, w, h]| px >= x && px <= x + w && py >= y && py <= y + h);
                            if hit_header {
                                let outcome =
                                    on_action(s, AppMoreAction::OpenAdopt { opener: AdoptOpener::Header }, tx);
                                if outcome.opened {
                                    tx.focus(cancel_cb, false);
                                }
                            } else {
                                dispatch_plain_action(s, AppMoreAction::CloseAdopt, on_action, tx);
                                let st = access(s);
                                st.layer = None;
                                st.finish_popover_close(&p_cb, None, hdr_conn_dismiss, false, tx);
                            }
                        });
                        return;
                    }
                    dispatch_plain_action(s, AppMoreAction::CloseAdopt, on_action, tx);
                    let st = access(s);
                    st.layer = None;
                    st.finish_popover_close(&p_dismiss, None, hdr_conn_dismiss, false, tx);
                });
        } else {
            pop = pop.modal_tx(true, move |s: &mut S, tx: &mut Tx| {
                let st = access(s);
                st.layer = None;
                st.finish_popover_close(&p_dismiss, None, hdr_conn_dismiss, false, tx);
            });
        }
        if let Some(w) = width_opt {
            pop = pop.w(w);
        }
        if let Some(lbl) = aria_label {
            pop = pop.label(lbl);
        }
        if let Some(lby) = labelled_by {
            pop = pop.labelled_by(lby);
        }
        if let Some(dby) = described_by {
            pop = pop.described_by(dby);
        }
        pop = shadows(pop, p.elevation.popover);
        root = root.child(popup_motion(pop, PopupMotion::Popover(Side::Bottom), m));
    }

    root
}

fn append_adopt_plan_rows(
    mut live_region: El,
    plan: &DesignAdoptPlan,
    changed: bool,
    orig_route: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    if changed {
        live_region = live_region
            .child(text("The page's files changed. Check the list again.").font(t.regular).color(p.text).wrap());
    }
    live_region = live_region
        .child(text(format!("{} gets v{}'s code.", plan.original.file, plan.n)).font(t.regular).color(p.text).wrap());
    let mut trashed_list = col().role("list").gap(2.0);
    for entry in &plan.trashed {
        trashed_list =
            trashed_list.child(text(entry.file.clone()).role("listitem").font(t.regular).color(p.text2).wrap());
    }
    live_region = live_region
        .child(col().gap(2.0).child(text("To the Trash:").font(t.regular).color(p.text)).child(trashed_list));
    live_region = live_region
        .child(text(adopt_frames_sentence(plan, orig_route)).font(t.regular).color(p.text).wrap())
        .child(text("You can undo this.").font(t.regular).color(p.text).wrap());
    live_region
}

fn submenu_items(
    sub: AppMoreSubmenu,
    download_formats: &[(String, String)],
) -> Vec<(Option<String>, String, Option<String>)> {
    match sub {
        AppMoreSubmenu::AddView => {
            let mut items: Vec<(Option<String>, String, Option<String>)> = APP_DEVICE_NAMES
                .into_iter()
                .map(|device| {
                    let preset = device.preset();
                    (
                        Some(device.as_str().to_owned()),
                        preset.label.to_owned(),
                        Some(format!("{} × {}", preset.width, preset.height)),
                    )
                })
                .collect();
            items.push((None, String::new(), None));
            items.push((Some("custom".to_owned()), "Custom…".to_owned(), None));
            items
        }
        AppMoreSubmenu::Download => {
            download_formats.iter().map(|(id, label)| (Some(id.clone()), label.clone(), None)).collect()
        }
    }
}

fn first_submenu_item_key(prefix: &str, sub: AppMoreSubmenu, download_formats: &[(String, String)]) -> Option<String> {
    let sub_key = format!("{prefix}-sub");
    submenu_items(sub, download_formats).into_iter().find_map(|(id, _, _)| id.map(|i| format!("{sub_key}-{i}")))
}

#[allow(clippy::too_many_arguments, reason = "renders right-anchored More submenu with full keyboard navigation")]
fn render_more_submenu<S: 'static>(
    prefix: &str,
    menu_key: &str,
    trigger_key: &str,
    sub: AppMoreSubmenu,
    viewport: AppViewport,
    download_formats: &[(String, String)],
    state: &AppMoreMenuState,
    access: fn(&mut S) -> &mut AppMoreMenuState,
    on_action: fn(&mut S, AppMoreAction, &mut Tx) -> AppMoreActionOutcome,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let sub_key = format!("{prefix}-sub");
    let sub_anchor = match sub {
        AppMoreSubmenu::AddView => format!("{menu_key}-add-view"),
        AppMoreSubmenu::Download => format!("{menu_key}-download"),
    };
    let items = submenu_items(sub, download_formats);

    let activate_sub_item = {
        let p_act = prefix.to_owned();
        let trig_act = trigger_key.to_owned();
        move |s: &mut S, id: &str, ring: bool, tx: &mut Tx| match sub {
            AppMoreSubmenu::AddView => {
                if id == "custom" {
                    access(s).open_custom(&p_act, viewport, tx);
                } else if let Some(device) = AppDevice::parse(id) {
                    let st = access(s);
                    st.menu.set_open(&mut st.layers, false, false);
                    st.close_sub();
                    dispatch_plain_action(s, AppMoreAction::AddView(AppViewSize::Device(device)), on_action, tx);
                    return_closing_focus(Some(&trig_act), &ClosingFocus::default(), ring, tx);
                }
            }
            AppMoreSubmenu::Download => {
                let st = access(s);
                st.menu.set_open(&mut st.layers, false, false);
                st.close_sub();
                dispatch_plain_action(s, AppMoreAction::Download { format: id.to_owned() }, on_action, tx);
                return_closing_focus(Some(&trig_act), &ClosingFocus::default(), ring, tx);
            }
        }
    };

    let nav_owned: Vec<(Option<String>, String)> = items.iter().map(|(id, lbl, _)| (id.clone(), lbl.clone())).collect();
    let sub_key_k = sub_key.clone();
    let sub_anchor_k = sub_anchor.clone();
    let activate_k = activate_sub_item.clone();

    let mut sub_col = col()
        .key(sub_key.clone())
        .role("menu")
        .min_w(192.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored(sub_anchor, Side::Right, Align::Start, 4.0)
        .raise()
        .on_key(move |s: &mut S, ev, tx| {
            if ev.key == Key::Left {
                access(s).close_sub();
                tx.focus(sub_anchor_k.clone(), true);
                return true;
            }
            let nav_refs: Vec<MenuNav<'_>> =
                nav_owned.iter().map(|(id, lbl)| MenuNav::new(lbl, id.is_none())).collect();
            let st = access(s);
            match st.sub_menu.key(&mut st.layers, &ev.key, &nav_refs) {
                MenuKey::Moved => {
                    if let Some(idx) = st.sub_menu.highlighted
                        && let Some((Some(id), _)) = nav_owned.get(idx)
                    {
                        tx.focus(format!("{sub_key_k}-{id}"), true);
                    }
                    true
                }
                MenuKey::Activate(idx) => {
                    if let Some((Some(id), _)) = nav_owned.get(idx) {
                        activate_k(s, id, true, tx);
                    }
                    true
                }
                MenuKey::Closed => {
                    st.close_sub();
                    tx.focus(sub_anchor_k.clone(), true);
                    true
                }
                MenuKey::Kept => true,
                MenuKey::Ignored => false,
            }
        });
    sub_col = shadows(sub_col, p.elevation.popover);

    for (idx, (id_opt, label, detail)) in items.into_iter().enumerate() {
        let Some(id) = id_opt else {
            sub_col = sub_col.child(el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator));
            continue;
        };
        let lit = state.sub_menu.highlighted == Some(idx);
        let (fill, ink) =
            if lit { (p.fill_accent.rest, p.fill_accent.foreground) } else { (aiden_ui::pal::CLEAR, p.text) };
        let mut row_el = row()
            .key(format!("{sub_key}-{id}"))
            .role("menuitem")
            .label(label.clone())
            .focusable(true)
            .no_focus_ring()
            .items_center()
            .gap(8.0)
            .min_h(28.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .fill(fill);
        if let Some(detail) = detail {
            row_el = row_el
                .child(text(label).font(t.regular).color(ink).grow(1.0).min_w(0.0))
                .child(text(detail).font(t.small).color(if lit { ink } else { p.text3 }).ml(16.0));
        } else {
            row_el = row_el.child(text(label).font(t.regular).color(ink));
        }
        let act_press = activate_sub_item.clone();
        row_el = row_el
            .on_hover_change(move |s: &mut S, inside: bool, _| {
                access(s).sub_menu.hover(inside.then_some(idx));
            })
            .on_press(move |s: &mut S, tx: &mut Tx| {
                act_press(s, &id, tx.focus_visible(), tx);
            });
        sub_col = sub_col.child(row_el);
    }

    popup_motion(sub_col, PopupMotion::Popover(Side::Right), m)
}

fn dispatch_plain_action<S: 'static>(
    s: &mut S,
    action: AppMoreAction,
    on_action: fn(&mut S, AppMoreAction, &mut Tx) -> AppMoreActionOutcome,
    tx: &mut Tx,
) {
    let outcome = on_action(s, action, tx);
    debug_assert!(!outcome.opened || !outcome.to_composer);
}

#[allow(clippy::too_many_arguments, reason = "internal dispatcher for More menu items")]
fn activate_more_item<S: 'static>(
    s: &mut S,
    id: &str,
    prefix: &str,
    trigger_key: &str,
    composer_key: Option<&str>,
    access: fn(&mut S) -> &mut AppMoreMenuState,
    on_action: fn(&mut S, AppMoreAction, &mut Tx) -> AppMoreActionOutcome,
    tx: &mut Tx,
) {
    let st = access(s);
    st.menu.set_open(&mut st.layers, false, false);
    st.close_sub();
    let finish_or_focus_composer = |outcome: AppMoreActionOutcome, tx: &mut Tx| {
        if outcome.to_composer
            && let Some(comp) = composer_key
        {
            tx.focus(comp.to_owned(), false);
        } else {
            return_closing_focus(Some(trigger_key), &ClosingFocus::default(), tx.focus_visible(), tx);
        }
    };
    match id {
        "toggle-dark" => {
            let outcome = on_action(s, AppMoreAction::ToggleDark, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "duplicate" => {
            let outcome = on_action(s, AppMoreAction::Duplicate, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "trash" => {
            access(s).open_trash(prefix, tx);
        }
        "remove" => {
            let outcome = on_action(s, AppMoreAction::Remove, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "check-consistency" => {
            let outcome = on_action(s, AppMoreAction::CheckConsistency, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "explore" => {
            let outcome = on_action(s, AppMoreAction::Explore, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "toggle-ready" => {
            let outcome = on_action(s, AppMoreAction::ToggleReady, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "reconfirm-ready" => {
            let outcome = on_action(s, AppMoreAction::ReconfirmReady, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "handoff-pr" => {
            let outcome = on_action(s, AppMoreAction::HandoffPr, tx);
            finish_or_focus_composer(outcome, tx);
        }
        "adopt" => {
            let outcome = on_action(s, AppMoreAction::OpenAdopt { opener: AdoptOpener::Menu }, tx);
            if outcome.opened {
                access(s).open_adopt_from_menu(prefix, tx);
            } else {
                return_closing_focus(Some(trigger_key), &ClosingFocus::default(), tx.focus_visible(), tx);
            }
        }
        _ => {}
    }
}
