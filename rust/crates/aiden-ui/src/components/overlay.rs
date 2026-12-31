//! Overlays (design.md 2.10): `Dialog`/`AlertDialog`, menus (`DropdownMenu`, `ContextMenu`,
//! `Select` content), `Popover`, `HoverCard`, `Tooltip` and `InfoHint` views.
//!
//! Each overlay's open state is a value the app owns ([`DialogState`], [`MenuState`],
//! [`PopoverState`]); `sync` joins or leaves the app's [`LayerStack`] so custom layers know what
//! covers them. Escape reaches overlays first ([`route_escape`]), then uncovered custom layers.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use aiden_theme::generated::{RADII, Z};
use rune::{
    Align, El, HasPopup, Icon, Key, KeyEvent, OverlayTarget, ScrollSpec, Side, Transition, Tx, col, el, icon, row, text,
};

use crate::components::button::{Button, Variant as ButtonVariant};
use crate::focus::FocusExt;
use crate::focus_return::{ClosingFocus, return_closing_focus};
use crate::info_hint::{CLOSE_DELAY_MS, OPEN_DELAY_MS, OpenHint};
use crate::layers::{EscapeKey, LayerId, LayerKind, LayerSlot, LayerStack};
use crate::modality::{ModalityKey, ModalityTracker};
use crate::motion::Motion;
use crate::pal::Pal;
use crate::typeahead::{MENU_TYPEAHEAD_MS, Typeahead, typeahead_match};
use crate::typo::Type;

fn shadows(e: El, p: &Pal, layers: &[aiden_theme::ShadowSpec]) -> El {
    p.apply_shadows(e, layers)
}

/// `Dialog` sizes (`ui.tsx:1898-1903`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogSize {
    #[default]
    Default,
    Large,
    Wide,
    Full,
}

impl DialogSize {
    /// Width in points for a window `viewport_w` wide: `min(92vw, 440)`, 680, 860, `96vw`.
    pub fn width(self, viewport_w: f32) -> f32 {
        match self {
            DialogSize::Default => (viewport_w * 0.92).min(440.0),
            DialogSize::Large => (viewport_w * 0.92).min(680.0),
            DialogSize::Wide => (viewport_w * 0.92).min(860.0),
            DialogSize::Full => viewport_w * 0.96,
        }
    }
}

/// Where a dialog sits: the modal layer (z 50, modal shadow) or onboarding (z 70, onboarding
/// shadow).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogLayer {
    #[default]
    Modal,
    Onboarding,
}

impl DialogLayer {
    /// The overlay's z-index.
    pub const fn z(self) -> i32 {
        match self {
            DialogLayer::Modal => Z.modal,
            DialogLayer::Onboarding => Z.toast,
        }
    }

    /// The elevation the content carries.
    pub fn elevation(self, p: &Pal) -> &'static [aiden_theme::ShadowSpec] {
        match self {
            DialogLayer::Modal => p.elevation.modal,
            DialogLayer::Onboarding => p.elevation.onboarding,
        }
    }
}

/// What an Escape did to an overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeOutcome {
    /// Not ours (closed, covered, or composing): pass it on.
    Ignored,
    /// Swallowed without closing (`dismissDisabled`, busy).
    Kept,
    /// Closed.
    Closed,
}

/// A dialog's open state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialogState {
    pub open: bool,
    /// `dismissDisabled`: Escape and outside clicks keep it open.
    pub dismiss_disabled: bool,
    /// `cancelDisabled`: also blocks dismissal (and disables Cancel).
    pub cancel_disabled: bool,
    /// `busy`: blocks dismissal unless `allow_cancel_while_busy`.
    pub busy: bool,
    /// `allowCancelWhileBusy`.
    pub allow_cancel_while_busy: bool,
    /// The opener's key, for focus return.
    pub opener: Option<String>,
    /// Where focus goes instead of the opener (`renderer/lib/focus-return.ts`'s fallbacks).
    pub closing: ClosingFocus,
    /// Keyboard or pointer input, so the returned focus draws a ring only for the keyboard.
    pub modality: ModalityTracker,
    slot: LayerSlot,
}

impl DialogState {
    /// A closed dialog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a returned focus draws the keyboard ring: the person was using the keyboard.
    pub fn rings_visible(&self) -> bool {
        self.modality.rings_visible()
    }

    /// Opens over `layers`, remembering the opener.
    pub fn open(&mut self, layers: &mut LayerStack, opener: Option<&str>) {
        self.open = true;
        self.opener = opener.map(str::to_owned);
        self.sync(layers);
    }

    /// Closes (the caller returns focus through `focus_return`).
    pub fn close(&mut self, layers: &mut LayerStack) {
        self.open = false;
        self.sync(layers);
    }

    /// Joins or leaves the stack to match `open`.
    pub fn sync(&mut self, layers: &mut LayerStack) {
        self.slot.sync(layers, self.open, LayerKind::Modal, Some("dialog"), false);
    }

    /// The layer while open.
    pub fn layer(&self) -> Option<LayerId> {
        self.slot.id()
    }

    /// `dismissBlocked`: `dismissDisabled || cancelDisabled || (busy && !allowCancelWhileBusy)`.
    pub fn dismiss_blocked(&self) -> bool {
        self.dismiss_disabled || self.cancel_disabled || (self.busy && !self.allow_cancel_while_busy)
    }

    /// Radix's Escape: closes unless composing or dismissal is blocked; a refusing dialog still
    /// keeps the key from the layers under it.
    pub fn escape(&mut self, layers: &mut LayerStack, key: EscapeKey) -> EscapeOutcome {
        if key.is_escape && !key.composing {
            self.modality.key(ModalityKey { key: "Escape", ..ModalityKey::default() });
        }
        if !self.open || !key.is_escape || key.composing || !self.slot.is_top(layers) {
            return EscapeOutcome::Ignored;
        }
        if self.dismiss_blocked() {
            return EscapeOutcome::Kept;
        }
        self.close(layers);
        EscapeOutcome::Closed
    }
}

/// A menu's open state and highlighted item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    pub open: bool,
    pub highlighted: Option<usize>,
    /// Radix's `loop`: arrows wrap at the ends. Off by default, as in Radix and in every Aiden
    /// menu.
    pub loop_: bool,
    /// Each open change, in order (`onOpenChange`).
    pub changes: Vec<bool>,
    /// Keyboard or pointer input inside the menu; a moving pointer over a row is pointer
    /// navigation, and nav keys are keyboard navigation (`renderer/lib/input-modality.ts`).
    pub modality: ModalityTracker,
    /// Where focus goes when the menu closes without an item moving it.
    pub closing: ClosingFocus,
    /// The letters typed so far.
    typed: Typeahead,
    slot: LayerSlot,
}

/// What a key did inside an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Ignored,
    Moved,
    /// Enter/Space on the highlighted item.
    Activate(usize),
    Closed,
    /// Consumed without effect: Radix prevents Tab's default, so the menu stays open and focus
    /// stays in it.
    Kept,
}

/// One menu row as [`MenuState::key`] sees it: its label (typeahead), whether keys skip it and
/// whether it is the choice already made. Labels and separators are passed as disabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuNav<'a> {
    pub label: &'a str,
    pub disabled: bool,
    pub chosen: bool,
}

impl<'a> MenuNav<'a> {
    pub fn new(label: &'a str, disabled: bool) -> Self {
        Self { label, disabled, chosen: false }
    }

    /// Enter on the choice already made only closes the menu.
    #[must_use]
    pub fn chosen(self, chosen: bool) -> Self {
        Self { chosen, ..self }
    }

    /// The rows of `entries`, in order.
    pub fn of(entries: &'a [MenuEntry]) -> Vec<MenuNav<'a>> {
        entries.iter().map(|e| MenuNav::new(e.label(), !e.navigable()).chosen(e.chosen())).collect()
    }
}

impl MenuState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The key's name as `modalityFromKeydown` reads it (bare modifiers never arrive as keys).
    fn modality_key(key: &Key) -> Option<ModalityKey<'_>> {
        let name = match key {
            Key::Text(text) => Some(text.as_str()),
            Key::Enter => Some("Enter"),
            Key::Left => Some("ArrowLeft"),
            Key::Right => Some("ArrowRight"),
            Key::Up => Some("ArrowUp"),
            Key::Down => Some("ArrowDown"),
            Key::Home => Some("Home"),
            Key::End => Some("End"),
            Key::Escape => Some("Escape"),
            Key::Tab => Some("Tab"),
            _ => None,
        }?;
        Some(ModalityKey { key: name, ..ModalityKey::default() })
    }

    /// Opens (keyboard opens highlight the first item).
    pub fn set_open(&mut self, layers: &mut LayerStack, open: bool, highlight_first: bool) {
        if self.open != open {
            self.changes.push(open);
        }
        self.open = open;
        self.highlighted = if open && highlight_first { Some(0) } else { None };
        self.typed.clear();
        self.slot.sync(layers, open, LayerKind::Menu, None, false);
    }

    /// The pointer entered (`Some`) or left (`None`) a row: pointer and keys share one highlight.
    /// A pointer moving over a row is pointer navigation, so focus rings stand down until the
    /// next navigation key (`pointerMoveSteersFocus`).
    pub fn hover(&mut self, row: Option<usize>) {
        if row.is_some() {
            self.modality.pointer_move(1.0, 0.0, true);
        }
        self.highlighted = row;
    }

    /// Whether a focus returned by this menu draws the keyboard ring.
    pub fn rings_visible(&self) -> bool {
        self.modality.rings_visible()
    }

    /// The menu was unmounted while open.
    pub fn unmount(&mut self, layers: &mut LayerStack) {
        self.open = false;
        self.slot.sync(layers, false, LayerKind::Menu, None, false);
    }

    /// The layer while open.
    pub fn layer(&self) -> Option<LayerId> {
        self.slot.id()
    }

    /// Radix's menu keys over `rows` (disabled rows skipped): arrows stop at the ends unless
    /// `loop_`, Home/End jump, Enter/Space activate, Escape closes, Tab is kept, and letters typed
    /// within a second of each other move to the enabled row whose label starts with them. `now_ms`
    /// is the window clock.
    pub fn key(&mut self, layers: &mut LayerStack, key: &Key, rows: &[MenuNav<'_>], now_ms: f64) -> MenuKey {
        if !self.open {
            return MenuKey::Ignored;
        }
        if let Some(event) = Self::modality_key(key) {
            self.modality.key(event);
        }
        let count = rows.len();
        let enabled = |i: usize| rows.get(i).is_some_and(|r| !r.disabled);
        let wrap = self.loop_;
        let step = |from: Option<usize>, forward: bool| -> Option<usize> {
            let Some(start) = from else {
                return if forward { (0..count).find(|i| enabled(*i)) } else { (0..count).rev().find(|i| enabled(*i)) };
            };
            let mut i = start;
            for _ in 0..count {
                i = if forward && i + 1 < count {
                    i + 1
                } else if !forward && i > 0 {
                    i - 1
                } else if wrap {
                    if forward { 0 } else { count - 1 }
                } else {
                    // At an end without `loop`: stay.
                    return Some(start);
                };
                if enabled(i) {
                    return Some(i);
                }
            }
            Some(start)
        };
        match key {
            Key::Down => {
                self.highlighted = step(self.highlighted, true);
                MenuKey::Moved
            }
            Key::Up => {
                self.highlighted = step(self.highlighted, false);
                MenuKey::Moved
            }
            Key::Home => {
                self.highlighted = step(None, true);
                MenuKey::Moved
            }
            Key::End => {
                self.highlighted = step(None, false);
                MenuKey::Moved
            }
            Key::Enter => self.activate(layers, rows),
            Key::Text(t) => {
                let Some(query) = self.typed.push(t, now_ms, MENU_TYPEAHEAD_MS) else {
                    return if t == " " { self.activate(layers, rows) } else { MenuKey::Ignored };
                };
                let labels: Vec<&str> = rows.iter().map(|row| if row.disabled { "" } else { row.label }).collect();
                match typeahead_match(&labels, self.highlighted, query) {
                    Some(i) => {
                        self.highlighted = Some(i);
                        MenuKey::Moved
                    }
                    // A space inside a typed name never presses the row.
                    None if t == " " => MenuKey::Kept,
                    None => MenuKey::Ignored,
                }
            }
            Key::Escape => {
                self.set_open(layers, false, false);
                MenuKey::Closed
            }
            Key::Tab => MenuKey::Kept,
            _ => MenuKey::Ignored,
        }
    }

    fn activate(&mut self, layers: &mut LayerStack, rows: &[MenuNav<'_>]) -> MenuKey {
        match self.highlighted.and_then(|i| Some((i, rows.get(i)?))) {
            Some((i, row)) if !row.disabled => {
                self.set_open(layers, false, false);
                if row.chosen { MenuKey::Closed } else { MenuKey::Activate(i) }
            }
            _ => MenuKey::Ignored,
        }
    }
}

/// A popover's open state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PopoverState {
    pub open: bool,
    /// Keyboard or pointer input, for the focus ring a close draws.
    pub modality: ModalityTracker,
    /// Where focus goes when it closes.
    pub closing: ClosingFocus,
    slot: LayerSlot,
}

impl PopoverState {
    /// `defaultOpen` joins the stack at once.
    pub fn new(layers: &mut LayerStack, default_open: bool) -> Self {
        let mut s = Self::default();
        s.set_open(layers, default_open);
        s
    }

    pub fn set_open(&mut self, layers: &mut LayerStack, open: bool) {
        self.open = open;
        self.slot.sync(layers, open, LayerKind::Popover, None, false);
    }

    /// Whether a returned focus draws the keyboard ring.
    pub fn rings_visible(&self) -> bool {
        self.modality.rings_visible()
    }

    /// Escape closes it when it is on top.
    pub fn escape(&mut self, layers: &mut LayerStack, key: EscapeKey) -> EscapeOutcome {
        if key.is_escape && !key.composing {
            self.modality.key(ModalityKey { key: "Escape", ..ModalityKey::default() });
        }
        if !self.open || !key.is_escape || key.composing || !self.slot.is_top(layers) {
            return EscapeOutcome::Ignored;
        }
        self.set_open(layers, false);
        EscapeOutcome::Closed
    }
}

/// Routes one keydown: overlays first (`overlays` returns whether one consumed it), then custom
/// layers through [`LayerStack::dispatch_escape`]. Returns whether anything handled it.
pub fn route_escape(
    layers: &LayerStack,
    key: EscapeKey,
    overlays: impl FnOnce(EscapeKey) -> bool,
    custom: impl FnMut(LayerId) -> bool,
) -> bool {
    if overlays(key) {
        return true;
    }
    layers.dispatch_escape(key, custom)
}

/// Popup enter/exit motion (styles.css 1843-1859).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupMotion {
    /// `aiden-dialog-in`/`-out`: fade and scale from `--motion-popup-scale`, 200 ms standard in,
    /// `--motion-exit-duration` decelerate out.
    Dialog,
    /// `aiden-popover-in`/`-out` (`data-slot="popover-content"`: menus, popovers, hover cards,
    /// hints): fade, scale and a 4 pt shift toward the anchor, 200 ms standard in, 100 ms
    /// decelerate out.
    Popover(Side),
    /// `aiden-overlay-in`/`-out`: a fade, 160 ms ease-out in.
    Overlay,
    /// No animation (Radix tooltips carry none).
    None,
}

/// A presence curve that lands within one frame. Reduce Motion and Radix's unanimated tooltips
/// use it instead of `Anim::INSTANT` or `Transition::none()`: Rune plays only the outermost
/// inserted element's transition, and an instant or motionless one hands the entrance to the
/// first descendant's own default 0.3 s fade.
pub(crate) fn lands_at_once() -> rune::Anim {
    rune::Anim::new(rune::Curve::tween(0.001, rune::Easing::cubic(0.0, 0.0, 1.0, 1.0)))
}

/// Gives `e` the presence transition React's keyframes draw. Under Reduce Motion the popup
/// shows whole on the next frame and leaves the same way.
pub fn popup_motion(e: El, kind: PopupMotion, m: &Motion) -> El {
    if m.reduced || kind == PopupMotion::None {
        return e.transition(Transition::opacity()).transition_motion(lands_at_once(), lands_at_once());
    }
    match kind {
        PopupMotion::Dialog => e
            .transition(Transition::scale(m.popup_scale()).combined(Transition::opacity()))
            .transition_motion(m.small(), m.popup_exit()),
        PopupMotion::Popover(side) => {
            // `--popover-shift-*`: the content starts 4 pt back toward its trigger.
            let (x, y) = match side {
                Side::Top => (0.0, 4.0),
                Side::Left => (4.0, 0.0),
                Side::Right => (-4.0, 0.0),
                _ => (0.0, -4.0),
            };
            e.transition(Transition::scale(m.popup_scale()).combined(Transition::offset(x, y)))
                .transition_motion(m.small(), m.popover_exit())
        }
        PopupMotion::Overlay => {
            e.transition(Transition::opacity()).transition_motion(m.overlay_enter(), m.popup_exit())
        }
        PopupMotion::None => e,
    }
}

/// The dialog's view props (`ui.tsx` `DialogProps` that shape the frame).
#[derive(Clone, Copy, Debug)]
pub struct DialogFrame<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub size: DialogSize,
    pub layer: DialogLayer,
    pub viewport: (f32, f32),
}

type RunOverDialog = Rc<dyn Fn(&mut dyn std::any::Any, &mut Tx) -> bool>;

/// A control that sits above every dialog and must not dismiss one (TS: the window controls). The
/// modal takes every press outside it, so the open dialog runs the control that was pressed. Keep
/// it in the control's own press handler: it is forgotten once the control is gone.
pub struct OverDialogs {
    key: String,
    rect: rune::Live<[f32; 4]>,
    run: RunOverDialog,
}

thread_local! {
    /// The controls on screen (the UI runs on one thread).
    static OVER_DIALOGS: std::cell::RefCell<Vec<std::rc::Weak<OverDialogs>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The press being handled was on one of them, so it dismisses nothing.
    static PRESS_HANDLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl OverDialogs {
    /// Registers the control `key`, replacing its previous build.
    pub fn new<S: 'static>(key: &str, run: impl Fn(&mut S, &mut Tx) + 'static) -> Rc<Self> {
        OVER_DIALOGS.with(|controls| {
            let mut controls = controls.borrow_mut();
            // Rune writes the rect when it moves, so a rebuilt control keeps the one it has.
            let rect = controls
                .iter()
                .filter_map(std::rc::Weak::upgrade)
                .find(|c| c.key == key)
                .map_or_else(|| rune::Live::new([0.0; 4]), |c| c.rect.clone());
            let control = Rc::new(Self {
                key: key.to_owned(),
                rect,
                run: Rc::new(move |s, tx| s.downcast_mut::<S>().map(|s| run(s, tx)).is_some()),
            });
            controls.retain(|c| c.upgrade().is_some_and(|c| c.key != key));
            controls.push(Rc::downgrade(&control));
            control
        })
    }

    /// Where the control is drawn: give it to `El::drawn_rect_into`.
    pub fn rect(&self) -> &rune::Live<[f32; 4]> {
        &self.rect
    }

    /// Runs the control's action.
    pub fn run<S: 'static>(&self, s: &mut S, tx: &mut Tx) {
        (self.run)(s, tx);
    }
}

/// A modal's `on_any_press`: runs the [`OverDialogs`] control under a press outside the modal.
fn press_over_dialog<S: 'static>(s: &mut S, button: rune::PointerButton, at: rune::PointerEvent, tx: &mut Tx) {
    PRESS_HANDLED.set(false);
    let inside = at.x >= 0.0 && at.y >= 0.0 && at.x <= at.w && at.y <= at.h;
    if inside || button != rune::PointerButton::Primary {
        return;
    }
    let pressed = OVER_DIALOGS.with(|controls| {
        controls.borrow().iter().filter_map(std::rc::Weak::upgrade).find(|c| {
            let [x, y, w, h] = c.rect.get();
            at.window_x >= x && at.window_y >= y && at.window_x < x + w && at.window_y < y + h
        })
    });
    if let Some(control) = pressed {
        PRESS_HANDLED.set((control.run)(s, tx));
    }
}

/// The dialog content: radius 16, popover fill, modal (or onboarding) shadow, padding 24×20,
/// title heading2 600, description regular secondary mt 6, a scrolling body mt 16 (`min-h-0
/// overflow-y-auto px-0.5`), footer mt 20 gap 8 (see [`dialog_footer`]). Escape and outside
/// clicks dismiss only while `state` doesn't block dismissal (`dismissBlocked`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn dialog<S: 'static>(
    frame: DialogFrame<'_>,
    state: &DialogState,
    body: El,
    footer: Option<El>,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    dialog_with_icon(None, frame, state, body, footer, dismiss, m, p, t)
}

/// [`dialog`] with a service's mark before the title (`flex items-center gap-2.5`).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn dialog_with_icon<S: 'static>(
    mark: Option<El>,
    frame: DialogFrame<'_>,
    state: &DialogState,
    body: El,
    footer: Option<El>,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let DialogFrame { key, title, description, size, layer, viewport } = frame;
    let blocked = state.dismiss_blocked();
    let opener = state.opener.clone();
    let closing = state.closing.clone();
    // `returnFocus`: the opener, else the message box, else the app root, the ring only for the
    // keyboard. Rune's `return_focus` keeps a focus the app moved on purpose.
    let modality = state.modality;
    let heading =
        text(title.to_owned()).key(format!("{key}-title")).role("heading").level(2).font(t.heading2).color(p.text);
    let mut content = col()
        .key(key.to_owned())
        .role("dialog")
        .label(title.to_owned())
        .w(size.width(viewport.0))
        .radius(RADII.dialog)
        .fill(p.popover)
        .px(24.0)
        .py(20.0)
        .on_any_press(press_over_dialog::<S>)
        .modal_tx(!blocked, move |s: &mut S, tx: &mut Tx| {
            // Escape dismisses as ever: only a pointer press can be on a window control.
            if PRESS_HANDLED.take() && !tx.by_keys() {
                return;
            }
            // Radix's `onEscapeKeyDown`/`onPointerDownOutside` preventDefault while blocked.
            if !blocked {
                let ring = dismissal_rings(modality, tx);
                dismiss(s, tx);
                dialog_return_focus(opener.as_deref(), &closing, ring, tx);
            }
        })
        .child(match mark {
            Some(mark) => row().items_center().gap(10.0).child(mark.a11y_hidden()).child(heading),
            None => heading,
        });
    content = if size == DialogSize::Full {
        content.h(viewport.1 * 0.94).max_h(viewport.1 * 0.94)
    } else {
        content.max_h(viewport.1 * 0.85)
    };
    content = shadows(content, p, layer.elevation(p));
    if let Some(d) = description {
        content = content.child(text(d.to_owned()).font(t.regular).color(p.text2).mt(6.0).wrap());
    }
    // `overflow-y-auto` reserves the scrollbar gutter (`scrollbar-gutter: stable`).
    let mut scroller = col()
        .key(format!("{key}-body"))
        .mt(16.0)
        .min_h(0.0)
        .shrink()
        .pl(2.0)
        .pr(2.0 + crate::components::shell::SCROLLBAR_GUTTER)
        .scroll(ScrollSpec::default());
    if size == DialogSize::Full {
        scroller = scroller.grow(1.0);
    }
    content = content.child(scroller.child(body));
    if let Some(f) = footer {
        content = content.child(row().mt(20.0).gap(8.0).justify_end().child(f));
    }
    // The overlay: transparent, no blur, the content centred in it. Rune plays only the
    // outermost inserted element's transition, so `aiden-dialog-in`/`-out` rides on the overlay:
    // it is invisible, and scaling it about its centre scales the centred content about the
    // content's own centre, exactly the keyframes. (`aiden-overlay-in`'s fade has nothing to show
    // on a transparent overlay.)
    popup_motion(
        el().key(format!("{key}-overlay"))
            .absolute(0.0, 0.0)
            .size(viewport.0, viewport.1)
            .fill(crate::pal::CLEAR)
            .items_center()
            .justify_center(),
        PopupMotion::Dialog,
        m,
    )
    .child(content)
}

/// `AlertDialog`'s view props.
#[derive(Clone, Copy, Debug)]
pub struct AlertFrame<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub layer: DialogLayer,
    pub viewport: (f32, f32),
}

/// `AlertDialog`'s width: `w-[min(92vw,420px)]`.
pub fn alert_dialog_width(viewport_w: f32) -> f32 {
    (viewport_w * 0.92).min(420.0)
}

/// `AlertDialog` (`ui.tsx`): an `alertdialog` content `min(92vw, 420)` wide, radius 16,
/// popover fill, modal (or onboarding) shadow, padding 24×20; title heading2 600; description
/// regular secondary mt 8; `body` (`text-small text-primary`, the caller's) only when given, mt
/// 12 and scrolling past 46% of the viewport; footer mt 20 gap 8. Radix AlertDialog never closes
/// on an outside click; Escape closes it unless `busy`.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn alert_dialog<S: 'static>(
    frame: AlertFrame<'_>,
    state: &DialogState,
    body: Option<El>,
    footer: El,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    alert_dialog_with(frame, t.regular, state, body, footer, dismiss, m, p, t)
}

/// [`alert_dialog`] whose description is a `<Text variant="small" color="secondary">` (the
/// chat sidebar's delete confirmations): the inline `text-small` span sits in the wrapper's
/// `mt-2 text-regular` block, so its glyphs are 12 pt on the wrapper's 20 pt lines.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn alert_dialog_small_description<S: 'static>(
    frame: AlertFrame<'_>,
    state: &DialogState,
    body: Option<El>,
    footer: El,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let description = rune::TextStyle { line_height: t.regular.line_height, ..t.small };
    alert_dialog_with(frame, description, state, body, footer, dismiss, m, p, t)
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn alert_dialog_with<S: 'static>(
    frame: AlertFrame<'_>,
    description_font: rune::TextStyle,
    state: &DialogState,
    body: Option<El>,
    footer: El,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let AlertFrame { key, title, description, layer, viewport } = frame;
    let busy = state.busy;
    let opener = state.opener.clone();
    let closing = state.closing.clone();
    let modality = state.modality;
    let mut content = col()
        .key(key.to_owned())
        .role("alertdialog")
        .label(title.to_owned())
        .busy(busy)
        .w(alert_dialog_width(viewport.0))
        .radius(RADII.dialog)
        .fill(p.popover)
        .px(24.0)
        .py(20.0)
        .on_any_press(press_over_dialog::<S>)
        .modal_tx(false, move |s: &mut S, tx: &mut Tx| {
            // `onEscapeKeyDown`: `busy && event.preventDefault()`.
            if !busy {
                let ring = dismissal_rings(modality, tx);
                dismiss(s, tx);
                dialog_return_focus(opener.as_deref(), &closing, ring, tx);
            }
        })
        .child(
            text(title.to_owned()).key(format!("{key}-title")).role("heading").level(2).font(t.heading2).color(p.text),
        );
    content = shadows(content, p, layer.elevation(p));
    if let Some(d) = description {
        content = content.child(text(d.to_owned()).font(description_font).color(p.text2).mt(8.0).wrap());
    }
    if let Some(body) = body {
        content = content.child(
            col()
                .key(format!("{key}-body"))
                .mt(12.0)
                .min_h(0.0)
                .max_h(viewport.1 * 0.46)
                .pr(crate::components::shell::SCROLLBAR_GUTTER)
                .scroll(ScrollSpec::default())
                .child(body),
        );
    }
    content = content.child(row().mt(20.0).gap(8.0).justify_end().child(footer));
    popup_motion(
        el().key(format!("{key}-overlay"))
            .absolute(0.0, 0.0)
            .size(viewport.0, viewport.1)
            .fill(crate::pal::CLEAR)
            .items_center()
            .justify_center(),
        PopupMotion::Dialog,
        m,
    )
    .child(content)
}

/// The dialog's footer actions.
pub struct DialogActions<'a, S> {
    pub key: &'a str,
    /// `cancelLabel` (default “Cancel”, or “Close” when the confirm action is hidden).
    pub cancel_label: Option<&'a str>,
    /// `confirmLabel` (default “Done”).
    pub confirm_label: Option<&'a str>,
    pub confirm_hidden: bool,
    pub confirm_disabled: bool,
    /// `AlertDialog`'s `confirmVariant="destructive"`: the confirm draws as the destructive button.
    pub confirm_destructive: bool,
    pub on_cancel: super::Handler<S>,
    pub on_confirm: super::Handler<S>,
}

/// The footer `Dialog` draws (`ui.tsx:1842-1931`): a filled Cancel (or Close), disabled while
/// dismissal is blocked, then an accent (or destructive) Confirm, disabled while `confirm_disabled` or busy.
pub fn dialog_footer<S: 'static>(actions: DialogActions<'_, S>, state: &DialogState, p: &Pal, t: &Type) -> El {
    let DialogActions {
        key,
        cancel_label,
        confirm_label,
        confirm_hidden,
        confirm_disabled,
        confirm_destructive,
        on_cancel,
        on_confirm,
    } = actions;
    let cancel = cancel_label.unwrap_or(if confirm_hidden { "Close" } else { "Cancel" });
    let mut r = row().gap(8.0).child(
        Button::new(format!("{key}-cancel"), cancel)
            .variant(ButtonVariant::Filled)
            .disabled(state.dismiss_blocked())
            .on_press(move |s: &mut S, tx| on_cancel(s, tx))
            .build(p, t),
    );
    if !confirm_hidden {
        r = r.child(
            Button::new(format!("{key}-confirm"), confirm_label.unwrap_or("Done"))
                .variant(if confirm_destructive { ButtonVariant::Destructive } else { ButtonVariant::Accent })
                .disabled(confirm_disabled || state.busy)
                .on_press(move |s: &mut S, tx| on_confirm(s, tx))
                .build(p, t),
        );
    }
    r
}

/// The popup entrance pose at `t` ms into a `duration` ms entrance: scale from `--motion-popup-scale`
/// to 1 around the centre, opacity 0 → 1, without moving (`dialog-motion-contract`).
pub fn popup_entrance(t_ms: f32, duration_ms: f32, reduced: bool) -> (f32, f32) {
    if reduced || duration_ms <= 0.0 {
        return (1.0, 1.0);
    }
    let x = (t_ms / duration_ms).clamp(0.0, 1.0);
    let e = crate::motion::STANDARD.eval(x);
    let s0 = aiden_theme::generated::MOTION.popup_scale;
    (s0 + (1.0 - s0) * e, e)
}

/// A menu row's colour (`DropdownMenuItem color`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuTone {
    #[default]
    Default,
    /// `color="red"`: `--support-red` ink, danger highlight.
    Red,
    /// `color="status-red"`: `--status-red` ink, danger highlight.
    StatusRed,
}

/// One menu item.
#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    /// Optional trailing detail span (`ml-4 shrink-0 text-small text-tertiary`), e.g. Snooze times.
    pub detail: Option<String>,
    /// Optional second line under the label (`mt-0.5 block text-small text-tertiary`).
    pub sublabel: Option<String>,
    pub icon: Option<&'static Icon>,
    /// The icon's own colour at rest (`<Clock className="text-status-warning" />`); lit rows use
    /// the row's ink.
    pub icon_ink: Option<rune::Color>,
    pub tone: MenuTone,
    pub disabled: bool,
    pub help: Option<String>,
    /// The words on the row and the pill after them, where the name says both: "Inbox" + "Beta".
    pub chip: Option<(&'static str, &'static str)>,
}

impl MenuItem {
    pub fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            detail: None,
            sublabel: None,
            icon: None,
            icon_ink: None,
            tone: MenuTone::Default,
            disabled: false,
            help: None,
            chip: None,
        }
    }

    /// Shows `label` with a quiet pill (`rounded-pill bg-control text-mini text-tertiary`) at the
    /// row's end; the item keeps its own accessible name.
    pub fn chip(mut self, label: &'static str, chip: &'static str) -> Self {
        self.chip = Some((label, chip));
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Adds the second line; it wraps, and the icon stays with the first line (`items-start`).
    pub fn sublabel(mut self, sublabel: impl Into<String>) -> Self {
        self.sublabel = Some(sublabel.into());
        self
    }

    pub fn icon(mut self, icon: &'static Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Draws the icon in `ink` while the row is not lit.
    pub fn icon_ink(mut self, ink: rune::Color) -> Self {
        self.icon_ink = Some(ink);
        self
    }

    pub fn tone(mut self, tone: MenuTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}

/// One row of a menu (`DropdownMenu*` / `ContextMenu*` parts).
#[derive(Clone, Debug)]
pub enum MenuEntry {
    /// `DropdownMenuItem`.
    Item(MenuItem),
    /// `DropdownMenuLabel`: `px 8 py 6 small-strong tertiary`.
    Label(String),
    /// What the menu is about, above its rows: `px-2.5 py-1.5`, a `small-strong` title with a
    /// `mini` note under it.
    Heading { title: String, note: String },
    /// `DropdownMenuSeparator`: `my 4 h 1 separator`.
    Separator,
    /// `DropdownMenuCheckboxItem`: `pl 28`, a 14 pt check at left 8, optional sublabel.
    Checkbox { item: MenuItem, checked: bool, sublabel: Option<String> },
    /// `DropdownMenuRadioItem`: `pl 28`, a 14 pt check at left 8 when selected.
    Radio { item: MenuItem, checked: bool },
    /// `SelectItem`: drawn as a radio row, but an `option` of a `listbox`, the popup a
    /// `SelectTrigger` says it opens.
    Option { item: MenuItem, checked: bool },
    /// `DropdownMenuSubTrigger`: a row with a 14 pt tertiary chevron; highlighted while `open`.
    Sub { item: MenuItem, open: bool },
}

impl MenuEntry {
    pub fn item(item: MenuItem) -> Self {
        MenuEntry::Item(item)
    }

    fn row_item(&self) -> Option<&MenuItem> {
        match self {
            MenuEntry::Item(i)
            | MenuEntry::Checkbox { item: i, .. }
            | MenuEntry::Radio { item: i, .. }
            | MenuEntry::Option { item: i, .. }
            | MenuEntry::Sub { item: i, .. } => Some(i),
            MenuEntry::Label(_) | MenuEntry::Heading { .. } | MenuEntry::Separator => None,
        }
    }

    /// The row's label (empty for a separator).
    pub fn label(&self) -> &str {
        match self {
            MenuEntry::Label(l) => l,
            MenuEntry::Heading { title, .. } => title,
            MenuEntry::Separator => "",
            _ => self.row_item().map_or("", |i| i.label.as_str()),
        }
    }

    /// Whether keys can highlight it.
    pub fn navigable(&self) -> bool {
        self.row_item().is_some_and(|i| !i.disabled)
    }

    /// Whether it is the choice already made: choosing it again only closes the menu.
    pub fn chosen(&self) -> bool {
        matches!(self, MenuEntry::Option { checked: true, .. } | MenuEntry::Radio { checked: true, .. })
    }
}

impl From<MenuItem> for MenuEntry {
    fn from(item: MenuItem) -> Self {
        MenuEntry::Item(item)
    }
}

/// Menu handlers: `select(id)`, `highlight(row)` for pointer enter/leave, `dismiss`.
pub struct MenuHandlers<S> {
    pub select: super::SelectHandler<S>,
    pub highlight: super::RowHandler<S>,
    pub dismiss: super::Handler<S>,
}

/// Whether the focus a dismissal returns draws the keyboard ring: the dismissal itself is the
/// latest input (`installInputModality`'s capture listeners), so Escape is keyboard modality and
/// an outside press is pointer modality.
fn dismissal_rings(mut modality: ModalityTracker, tx: &Tx) -> bool {
    if tx.by_keys() {
        modality.key(ModalityKey { key: "Escape", ..ModalityKey::default() });
    } else {
        modality.pointer_down();
    }
    modality.rings_visible()
}

/// A dismissed dialog's focus return. With a recorded opener (or one reported gone) it runs
/// `returnFocus` over it and the fallbacks. Without one, Rune's modal close already hands focus
/// back to what had it when the dialog opened, as Radix's Dialog records `activeElement`, so
/// asking for the message box here would pull focus away from that element.
fn dialog_return_focus(opener: Option<&str>, closing: &ClosingFocus, ring: bool, tx: &mut Tx) {
    if opener.is_some() || !closing.opener_present {
        return_closing_focus(opener, closing, ring, tx);
    }
}

/// An overlay's dismiss handler, wrapped so the primitive hands focus back to its trigger after
/// the app closes it (`renderer/lib/focus-return.ts`): the trigger, else the message box's entry,
/// else the app's focus root. The ring follows what Rune saw at the moment of dismissal, so an
/// outside click returns without a ring and Escape returns with one.
fn returning_dismiss<S: 'static>(
    anchor: &str,
    closing: ClosingFocus,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
) -> super::Handler<S> {
    let opener = anchor.to_owned();
    Box::new(move |s: &mut S, tx: &mut Tx| {
        let ring = tx.focus_visible();
        dismiss(s, tx);
        return_closing_focus(Some(&opener), &closing, ring, tx);
    })
}

thread_local! {
    /// The letters typed into the open [`menu`] and its key. Its key handler is made anew by every
    /// build, so they are kept here; only one menu takes keys at a time.
    static TYPED: RefCell<(String, Typeahead)> = const { RefCell::new((String::new(), Typeahead::new())) };
}

/// Radix's arrows, Home, End and typeahead inside an open [`menu`]: the highlight and focus move
/// together, starting at a list's checked option. A menu that keeps its own [`MenuState`] sets
/// its own handler over this one.
fn walk_rows<S: 'static>(
    key: &str,
    entries: &[MenuEntry],
    highlighted: Option<usize>,
    highlight: super::RowHandler<S>,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    let key = key.to_owned();
    let entries = entries.to_vec();
    let from = highlighted
        .or_else(|| entries.iter().position(|entry| matches!(entry, MenuEntry::Option { checked: true, .. })));
    move |s, ev, tx| {
        if ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        let typed = TYPED.take();
        let typed = if typed.0 == key { typed.1 } else { Typeahead::default() };
        let mut state = MenuState { open: true, highlighted: from, typed, ..MenuState::default() };
        let outcome = state.key(&mut LayerStack::default(), &ev.key, &MenuNav::of(&entries), tx.clock() * 1000.0);
        TYPED.set((key.clone(), std::mem::take(&mut state.typed)));
        match outcome {
            MenuKey::Moved => {}
            MenuKey::Kept => return matches!(ev.key, Key::Text(_)),
            _ => return false,
        }
        if let Some((row, item)) = state.highlighted.and_then(|row| Some((row, entries.get(row)?.row_item()?))) {
            highlight(s, Some(row));
            tx.focus(format!("{key}-{}", item.id), true);
        }
        true
    }
}

/// Menu content: `min-w 192 radius popover popover fill p 4 shadow-popover`; items `min-h 28
/// radius 8 px 8 py 4 gap 8`. One highlight, from keys and the pointer alike: `fill-accent`
/// with its foreground ink (red rows: `fill-danger`). `color="red"` rows draw `--support-red`,
/// `status-red` rows `--status-red`. Choosing the option or radio row already checked only closes
/// the menu: a `Select`'s `onValueChange` runs on a change, and a radio row chosen again changes nothing.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn menu<S: 'static>(
    key: &str,
    anchor: &str,
    entries: &[MenuEntry],
    highlighted: Option<usize>,
    handlers: MenuHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let MenuHandlers { select, highlight, dismiss } = handlers;
    let dismiss = Rc::new(returning_dismiss(anchor, ClosingFocus::default(), dismiss));
    let close = dismiss.clone();
    let role = if entries.iter().any(|entry| matches!(entry, MenuEntry::Option { .. })) { "listbox" } else { "menu" };
    let mut content = col()
        .key(key.to_owned())
        .role(role)
        .min_w(192.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored(anchor.to_owned(), Side::Bottom, Align::Start, 6.0)
        .raise()
        .on_key(walk_rows(key, entries, highlighted, highlight.clone()))
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| dismiss(s, tx));
    content = shadows(content, p, p.elevation.popover);
    for (i, entry) in entries.iter().enumerate() {
        let item = match entry {
            MenuEntry::Label(l) => {
                content = content.child(text(l.clone()).role("label").font(t.small).color(p.text3).px(8.0).py(6.0));
                continue;
            }
            MenuEntry::Heading { title, note } => {
                content = content.child(
                    col()
                        .px(10.0)
                        .py(6.0)
                        .child(text(title.clone()).font(t.small_strong).color(p.text).nowrap().truncate())
                        .child(text(note.clone()).font(t.mini).color(p.text3).wrap()),
                );
                continue;
            }
            MenuEntry::Separator => {
                content = content.child(el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator));
                continue;
            }
            MenuEntry::Item(item)
            | MenuEntry::Checkbox { item, .. }
            | MenuEntry::Radio { item, .. }
            | MenuEntry::Option { item, .. }
            | MenuEntry::Sub { item, .. } => item,
        };
        let open_sub = matches!(entry, MenuEntry::Sub { open: true, .. });
        let lit = (highlighted == Some(i) && !item.disabled) || open_sub;
        let red = item.tone != MenuTone::Default;
        let rest_ink = match item.tone {
            MenuTone::Default => p.text,
            MenuTone::Red => p.support[0].fill,
            MenuTone::StatusRed => p.status(crate::pal::Tone::Red).ink,
        };
        let (fill, ink) = match (lit, red) {
            (true, false) => (p.fill_accent.rest, p.fill_accent.foreground),
            (true, true) => (p.fill_danger.rest, p.fill_danger.foreground),
            (false, _) => (crate::pal::CLEAR, rest_ink),
        };
        let (role, checked, indicator) = match entry {
            MenuEntry::Checkbox { checked, .. } => ("menuitemcheckbox", Some(*checked), true),
            MenuEntry::Radio { checked, .. } => ("menuitemradio", Some(*checked), true),
            MenuEntry::Option { checked, .. } => ("option", Some(*checked), true),
            _ => ("menuitem", None, false),
        };
        let mut row_el = row()
            .key(format!("{key}-{}", item.id))
            .role(role)
            .label(item.label.clone())
            .focusable(!item.disabled)
            .no_focus_ring()
            .items_center()
            .gap(8.0)
            .min_h(28.0)
            .pr(8.0)
            .pl(if indicator { 28.0 } else { 8.0 })
            .py(4.0)
            .radius(RADII.menu)
            .fill(fill);
        if let Some(on) = checked {
            row_el = row_el.checked(on);
        }
        if let Some(help) = &item.help {
            row_el = row_el.help(help.clone()).description(help.clone());
        }
        if indicator && checked == Some(true) {
            row_el = row_el.child(
                el().absolute(8.0, 0.0)
                    .h_full()
                    .items_center()
                    .child(icon(&aiden_icons::lucide::CHECK, 14.0).color(ink)),
            );
        }
        if let Some(i) = item.icon {
            let glyph = icon(i, 16.0).color(item.icon_ink.filter(|_| !lit).unwrap_or(ink));
            row_el = if item.sublabel.is_some() {
                row_el.items_start().py(8.0).child(glyph.mt(2.0))
            } else {
                row_el.child(glyph)
            };
        }
        let shown = item.chip.map_or_else(|| item.label.clone(), |(label, _)| label.to_owned());
        let label = text(shown).font(t.regular).color(ink);
        row_el =
            match entry {
                MenuEntry::Item(MenuItem { sublabel: Some(sub), .. })
                | MenuEntry::Radio { item: MenuItem { sublabel: Some(sub), .. }, .. } => {
                    row_el.description(sub.clone()).child(col().min_w(0.0).shrink().gap(2.0).child(label).child(
                        text(sub.clone()).font(t.small).color(if lit { ink } else { p.text3 }).max_w(232.0).wrap(),
                    ))
                }
                MenuEntry::Checkbox { sublabel: Some(sub), .. } => {
                    row_el.child(col().min_w(0.0).child(label).child(
                        text(sub.clone()).font(t.small).color(if lit { ink } else { p.text3 }).max_w(288.0).wrap(),
                    ))
                }
                _ if item.detail.is_some() => {
                    let detail = item.detail.as_deref().unwrap_or_default();
                    row_el.child(label.nowrap()).child(el().grow(1.0)).child(
                        text(detail.to_owned())
                            .key(format!("{key}-{}-detail", item.id))
                            .font(t.small)
                            .color(if lit { ink } else { p.text3 })
                            .ml(16.0),
                    )
                }
                _ => row_el.child(label.min_w(0.0).shrink().nowrap().truncate()),
            };
        if let Some((_, chip)) = item.chip {
            row_el = row_el
                .child(el().grow(1.0))
                .child(el().px(6.0).radius(RADII.pill).fill(p.control).child(text(chip).font(t.mini).color(p.text3)));
        }
        if let MenuEntry::Sub { open, .. } = entry {
            row_el = row_el
                .has_popup(HasPopup::Menu)
                .expanded(*open)
                .child(el().grow(1.0))
                .child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0).color(if lit { ink } else { p.text3 }));
        }
        if item.disabled {
            row_el = row_el.opacity(super::DISABLED_OPACITY).disabled(true);
        } else {
            let sel = select.clone();
            let id = item.id.clone();
            let hi = highlight.clone();
            let chosen = entry.chosen();
            let close = close.clone();
            // Radix rows press on Return as well as Space.
            row_el = row_el
                .on_press(move |s: &mut S, tx: &mut Tx| if chosen { close(s, tx) } else { sel(s, &id, tx) })
                .press_on_return()
                .on_hover_change(move |s: &mut S, inside: bool, _tx: &mut Tx| {
                    hi(s, if inside { Some(i) } else { None });
                });
        }
        content = content.child(row_el);
    }
    popup_motion(content, PopupMotion::Popover(Side::Bottom), m)
}

/// A menu trigger: a button with `aria-haspopup=menu` and `aria-expanded`.
pub fn menu_trigger(trigger: El, open: bool) -> El {
    trigger.has_popup(HasPopup::Menu).expanded(open)
}

/// `PopoverContent` padding: React's default is `p-1`; call sites override with `p-0`, `p-2`
/// or `p-3`.
pub const POPOVER_PADDING: f32 = 4.0;

/// `Popover` content: radius popover, popover fill, popover shadow, side offset 6, `padding`
/// (see [`POPOVER_PADDING`]).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn popover<S: 'static>(
    key: &str,
    anchor: &str,
    body: El,
    padding: f32,
    dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
) -> El {
    let content = shadows(
        col()
            .key(key.to_owned())
            .role("dialog")
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(padding)
            .anchored(anchor.to_owned(), Side::Bottom, Align::Center, 6.0)
            .raise()
            .modal_tx(true, returning_dismiss(anchor, ClosingFocus::default(), dismiss))
            .child(body),
        p,
        p.elevation.popover,
    );
    popup_motion(content, PopupMotion::Popover(Side::Bottom), m)
}

/// `HoverCard`: a non-modal `w-64 p-3` popover shown while its trigger is hovered, side offset 8.
pub fn hover_card(key: &str, anchor: &str, body: El, m: &Motion, p: &Pal) -> El {
    let content = shadows(
        col()
            .key(key.to_owned())
            .w(256.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .padding(12.0)
            .anchored(anchor.to_owned(), Side::Bottom, Align::Start, 8.0)
            .child(body),
        p,
        p.elevation.popover,
    );
    popup_motion(content, PopupMotion::Popover(Side::Bottom), m)
}

/// `Tooltip` content: `max-w-64` radius menu, popover fill, `px 10 py 6`, `text-small primary`,
/// popover shadow. Radix tooltips carry no entrance animation.
pub fn tooltip(key: &str, anchor: &str, content: &str, p: &Pal, t: &Type) -> El {
    let tip = shadows(
        col()
            .key(key.to_owned())
            .role("tooltip")
            .label(content.to_owned())
            .max_w(256.0)
            .radius(RADII.menu)
            .fill(p.popover)
            .px(10.0)
            .py(6.0)
            .anchored(anchor.to_owned(), Side::Top, Align::Center, 6.0)
            .child(text(content.to_owned()).font(t.small).color(p.text).wrap()),
        p,
        p.elevation.popover,
    );
    popup_motion(tip, PopupMotion::None, &Motion::new(true))
}

/// The layer over the whole window that open hints are drawn in (main's `PopoverPrimitive.Portal`):
/// a row neither narrows a hint's text nor covers it. The app's root view declares it.
pub const INFO_HINTS: OverlayTarget = OverlayTarget::new("info-hints");

/// `InfoHint` trigger: a 24² circle (`size-6`, WCAG 2.2 AA SC 2.5.8) with the Info glyph (14),
/// named “About <topic>”; hover and open draw `bg-control` with primary ink.
pub fn info_hint_trigger(key: &str, topic: &str, open: bool, p: &Pal) -> El {
    info_hint_trigger_for(key, topic, None, open, p)
}

/// Like [`info_hint_trigger`], also wiring `aria-describedby` to `content_key` while open (`#1133`).
pub fn info_hint_trigger_for(key: &str, topic: &str, content_key: Option<&str>, open: bool, p: &Pal) -> El {
    let ink = if open { p.text } else { p.text3 };
    let mut trigger = el()
        .key(key.to_owned())
        .role("button")
        .label(format!("About {topic}"))
        .expanded(open)
        .focusable(true)
        .size(24.0, 24.0)
        .items_center()
        .justify_center()
        .radius(RADII.pill)
        .fill(if open { p.control } else { crate::pal::CLEAR })
        .hover_fill(p.control)
        .hover_group()
        .focus_default(p)
        .color(ink)
        .child(icon(&aiden_icons::lucide::INFO, 14.0).color(ink).group_color(p.text).a11y_hidden());
    if open && let Some(content) = content_key {
        trigger = trigger.described_by(content.to_owned());
    }
    trigger
}

/// `InfoHint` content: max-w 256, radius popover, `px 12 py 10`, small secondary (wrapping),
/// z toast.
pub fn info_hint_content(key: &str, anchor: &str, body: &str, m: &Motion, p: &Pal, t: &Type) -> El {
    let content = shadows(
        col()
            .key(key.to_owned())
            .role("tooltip")
            .max_w(256.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .px(12.0)
            .py(10.0)
            .anchored(anchor.to_owned(), Side::Bottom, Align::Start, 6.0)
            .child(text(body.to_owned()).font(t.small).color(p.text2).wrap()),
        p,
        p.elevation.popover,
    );
    popup_motion(content, PopupMotion::Popover(Side::Bottom), m)
}

/// An `InfoHint`: the "About <topic>" button, with `body` in its popover while `open` holds `key`.
/// It opens when the pointer rests on it or the keyboard reaches it; a click, Return or Space
/// pins it, and Escape closes it.
pub fn info_hint<S: 'static>(
    key: &str,
    (topic, body): (&str, &str),
    open: &OpenHint,
    slot: impl Fn(&mut S) -> &mut OpenHint + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let shown = open.is_open(key);
    let tip = format!("{key}-tip");
    let slot = Rc::new(slot);
    let id: Rc<str> = key.into();
    let on = |act: fn(&mut OpenHint, &str, bool)| {
        let (slot, id) = (slot.clone(), id.clone());
        move |s: &mut S, on: bool, _: &mut Tx| act(slot(s), &id, on)
    };
    let (press, escape) = ((slot.clone(), id.clone()), (slot.clone(), id.clone()));
    let trigger = info_hint_trigger_for(key, topic, Some(&tip), shown, p)
        .on_press(move |s: &mut S| press.0(s).press(&press.1))
        .press_on_return()
        .on_focus_change(on(OpenHint::focus))
        // Escape closes the open hint and goes no further, as Radix's popover does.
        .on_key(move |s: &mut S, ev, _tx: &mut Tx| {
            ev.key == Key::Escape && escape.0(s).is_open(&escape.1) && escape.0(s).close()
        });
    let delay = |ms: f64| Duration::from_millis(ms as u64);
    let mut wrap = row()
        .key(format!("{key}-hint"))
        .items_center()
        .on_hover_change(on(OpenHint::hover))
        .hover_delays(delay(OPEN_DELAY_MS), delay(CLOSE_DELAY_MS))
        .child(trigger);
    if shown {
        let text = info_hint_content(&tip, key, body, m, p, t)
            // A press on the text is not one on the row beneath it.
            .on_press(|_: &mut S| {})
            .on_hover_change(on(OpenHint::hover_text))
            .hover_delays(Duration::ZERO, delay(CLOSE_DELAY_MS));
        wrap = wrap.portal(INFO_HINTS, text);
    }
    wrap
}

/// One-shot return-focus target (`ProviderEditorFocusTarget` in `provider-editor-focus.ts`).
/// Capturing every open path and consuming on close prevents an earlier Configure button from
/// stealing focus after a later Add-provider flow; detached controls are never focused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderEditorFocusTarget<T> {
    target: Option<(T, bool)>,
}

impl<T> ProviderEditorFocusTarget<T> {
    pub fn new() -> Self {
        Self { target: None }
    }

    pub fn capture(&mut self, target: Option<(T, bool)>) {
        self.target = target;
    }

    pub fn take(&mut self) -> Option<T> {
        let (target, connected) = self.target.take()?;
        connected.then_some(target)
    }
}
