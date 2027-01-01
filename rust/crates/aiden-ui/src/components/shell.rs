//! Shell chrome: `SplitView` (the sidebar, its resize divider, the compact overlay and its
//! scrim, drawn from `aiden_shell_core::split::SplitState`) and `ScrollArea` (stable scrollbar
//! gutter).

use std::borrow::Cow;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_shell_core::split::DividerKey;
pub use aiden_shell_core::split::{SidebarLimits, SplitEffect, SplitEvent, SplitState};
use aiden_theme::generated::RADII;
use rune::{Cursor, El, GrowthSpec, Key, KeyEvent, Orientation, Phase, ScrollSpec, Tx, col, el, icon, row, text};

use crate::focus::RING_REACH;
use crate::layers::{LayerKind, LayerSlot, LayerStack};
use crate::motion::Motion;
use crate::pal::{Pal, Tone};
use crate::shape::ShapeExt;
use crate::typo::Type;

/// Below this window width the sidebar overlays the page.
pub const COMPACT_BREAKPOINT: f32 = aiden_shell_core::split::COMPACT_VIEWPORT_WIDTH;
/// The scrollbar gutter `ScrollArea` always reserves (`scrollbar-gutter: stable` with
/// `scrollbar-width: thin`): Chromium reserves 11 CSS px for it on macOS (classic scrollbars) and
/// 10 on Linux (measured in the Linux golden container's Chromium, `rust/tools/linux`).
pub const SCROLLBAR_GUTTER: f32 = if cfg!(target_os = "macos") { 11.0 } else { 10.0 };

/// `.scroll-edge-mask`'s fade (`--scroll-fade-size`, renderer/styles.css:805): the sidebar, the
/// Settings pages and every `ScrollArea` have it; dialogs and onboarding scroll without one.
pub const SCROLL_EDGE_FADE: f32 = 14.0;

/// `scroller` with [`SCROLL_EDGE_FADE`] (`.scroll-edge-mask`).
pub fn edge_faded(p: &Pal, scroller: El) -> El {
    p.apply_scroll_edge_fade(scroller, SCROLL_EDGE_FADE)
}

/// The list of a sidebar: [`edge_faded`], with room at its top for the first row's focus ring
/// (`-mt-1 pt-1`, ui-split-view.tsx).
pub fn sidebar_scroller(p: &Pal, scroller: El) -> El {
    edge_faded(p, scroller).mt(-RING_REACH).pt(RING_REACH)
}

/// The divider's hit width (`w-[7px]`); `-mx-[3px]` leaves it 1 pt of layout.
pub const DIVIDER_HIT_WIDTH: f32 = 7.0;

/// What the split view's controls ask for; the host applies it with [`SplitView::step`] and
/// handles the returned effects (persistence, focus).
pub type SplitHandler<S> = Rc<dyn Fn(&mut S, SplitEvent, &mut Tx)>;

/// The split view's sidebar state: a [`SplitState`] plus the compact sheet's layer.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitView {
    state: SplitState,
    slot: LayerSlot,
}

impl Default for SplitView {
    fn default() -> Self {
        Self::with_limits(SidebarLimits::COMPONENT_DEFAULT, false, f32::NAN, 1280.0)
    }
}

impl SplitView {
    /// The component's fallback limits (260, 220–340) at a 1280 pt window.
    pub fn new() -> Self {
        Self::default()
    }

    /// A split within `limits` (the app passes [`SidebarLimits::APP`]: 272, 236–340), restored
    /// from a saved width and collapsed flag, in a window `viewport_w` wide.
    pub fn with_limits(limits: SidebarLimits, collapsed: bool, width: f32, viewport_w: f32) -> Self {
        Self { state: SplitState::with_limits(limits, collapsed, width, viewport_w), slot: LayerSlot::default() }
    }

    /// The state the view draws.
    pub fn state(&self) -> &SplitState {
        &self.state
    }

    /// The sidebar width in points.
    pub fn width(&self) -> f32 {
        self.state.width
    }

    /// Whether the window is compact.
    pub fn is_compact(window_w: f32) -> bool {
        window_w < COMPACT_BREAKPOINT
    }

    /// Applies an event and keeps the compact sheet's layer in step.
    pub fn step(&mut self, layers: &mut LayerStack, event: SplitEvent) -> Vec<SplitEffect> {
        let effects = self.state.step(event);
        let open = self.state.compact_open() && !self.state.content_modal_open;
        self.slot.sync(layers, open, LayerKind::Sheet, Some("compact-sidebar"), true);
        effects
    }

    /// Opens or closes the compact overlay (a sheet layer).
    pub fn set_compact_open(&mut self, layers: &mut LayerStack, open: bool) {
        self.step(layers, SplitEvent::SetCollapsed(!open));
    }

    /// The compact overlay is open.
    pub fn compact_open(&self) -> bool {
        self.state.compact_open()
    }

    /// Whether the compact sidebar traps Tab: only while it is the top layer, so a dialog that
    /// opened before it keeps Tab.
    pub fn traps_tab(&self, layers: &LayerStack) -> bool {
        self.compact_open() && self.slot.is_top(layers)
    }

    /// The divider's keys as a [`SplitEvent`]: arrows by 16 (Shift 40), Home/End to the bounds,
    /// Return collapses. `None` for any other key.
    pub fn divider_event(ev: &KeyEvent) -> Option<SplitEvent> {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
            return None;
        }
        let key = match ev.key {
            Key::Left => DividerKey::Left,
            Key::Right => DividerKey::Right,
            Key::Home => DividerKey::Home,
            Key::End => DividerKey::End,
            Key::Enter => DividerKey::Enter,
            _ => return None,
        };
        Some(SplitEvent::Key(key, ev.mods.shift))
    }

    /// The view (`SplitViewRoot`): the sidebar `aside` (its width and opacity easing over 300 ms
    /// on the emphasized curve, inert while collapsed or under a content modal), the spacer that
    /// reserves its width, the focusable `Resize sidebar` separator, and the page (inert under
    /// the compact sheet). In a compact window the open sidebar floats over a `Close sidebar`
    /// scrim with the dialog shadow, at most `viewport − 56` wide.
    pub fn view<S: 'static>(
        &self,
        key: &str,
        sidebar: El,
        page: El,
        on_event: SplitHandler<S>,
        motion: &Motion,
        p: &Pal,
    ) -> El {
        let st = &self.state;
        let compact = st.compact();
        let hidden = st.collapsed || st.content_modal_open;
        let compact_open = st.compact_open() && !st.content_modal_open;
        let rendered = if st.collapsed { 0.0 } else { st.rendered_width() };
        // `duration-300 ease-emphasized`, `motion-reduce:transition-none`.
        let ease = motion.sidebar();
        let compact_overlay = compact && !st.collapsed;
        let inner =
            col().w_full().h_full().clip_rounded(0.0).child(col().w(st.rendered_width()).h_full().child(sidebar));
        let inner = if compact_overlay { inner.fill(p.sidebar) } else { inner };
        let mut aside = col()
            .key(format!("{key}-sidebar"))
            .absolute(0.0, 0.0)
            .w(rendered)
            .h_full()
            .fill(if compact_overlay { p.window_base } else { p.sidebar })
            .opacity(if st.collapsed { 0.0 } else { 1.0 })
            .frame_motion(ease)
            .opacity_motion(ease)
            .paint_order(if compact_overlay { 30 } else { 10 })
            // `overflow-hidden` clips the content only: a Rune clip on the aside itself would
            // also clip the compact sheet's `shadow-dialog`, which CSS paints outside the box.
            .child(inner);
        if compact_overlay {
            aside = p.apply_shadows(aside, p.elevation.dialog);
        }
        if hidden {
            aside = aside.inert().a11y_hidden();
        }
        let spacer = el().key(format!("{key}-spacer")).w(st.reserved_width()).h_full().frame_motion(ease).a11y_hidden();
        let divider = divider(key, st, on_event.clone(), p);
        let mut main = col().key(format!("{key}-main")).grow(1.0).min_w(0.0).h_full().fill(p.background).child(page);
        if compact_open {
            main = main.inert().a11y_hidden();
        }
        let mut root = row().key(key.to_owned()).w_full().h_full().clip_rounded(0.0);
        if compact_open {
            let close = on_event.clone();
            root = root.child(
                el().key(format!("{key}-scrim"))
                    .role("button")
                    .label("Close sidebar")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .fill(p.scrim)
                    .paint_order(20)
                    .on_press(move |s: &mut S, tx: &mut Tx| close(s, SplitEvent::Toggle, tx)),
            );
        }
        root.child(aside).child(spacer).child(divider).child(main)
    }
}

/// How wide a divider's line gets while the divider has keyboard focus (`before:w-0.5`).
pub const DIVIDER_FOCUS_WIDTH: f32 = 2.0;

/// What a panel divider draws: a 1 pt line `lead` points into its hit area, `ends` points short of
/// it at both ends. The line darkens under the pointer; with keyboard focus it is 2 pt wide in the
/// focus colour. That is a divider's whole focus mark: a ring around a divider as long as its
/// panel is always cut off at the panel's edges (`[data-resize-divider]`, renderer/styles.css).
pub fn divider_line(orientation: Orientation, lead: f32, ends: f32, p: &Pal) -> El {
    let line = |thickness: f32| {
        let line = el().a11y_hidden();
        match orientation {
            Orientation::Horizontal => line.pin(Some(ends), Some(lead), Some(ends), None).h(thickness),
            Orientation::Vertical => line.pin(Some(lead), Some(ends), None, Some(ends)).w(thickness),
        }
    };
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(line(1.0).fill(p.separator).hover_fill(p.text.alpha(p.text.a * 0.2)))
        .child(line(DIVIDER_FOCUS_WIDTH).focus_fill(p.focus_ring))
}

/// The `Resize sidebar` separator: a 7 pt hit area with a 1 pt separator line, focusable while
/// the sidebar is docked open, with `aria-valuenow/min/max`, keys and drag. Hidden (no pointer,
/// no focus) while collapsed, compact or under a content modal.
fn divider<S: 'static>(key: &str, st: &SplitState, on_event: SplitHandler<S>, p: &Pal) -> El {
    let enabled = st.divider_visible();
    let mut d = el()
        .key(format!("{key}-divider"))
        .role("separator")
        .label("Resize sidebar")
        .orientation(Orientation::Vertical)
        .range_value(f64::from(st.width), f64::from(st.limits.min), f64::from(st.limits.max))
        .w(DIVIDER_HIT_WIDTH)
        .mx(-3.0)
        .h_full()
        .paint_order(20)
        .no_focus_ring()
        .child(divider_line(Orientation::Vertical, 3.0, 0.0, p));
    if !enabled {
        // `pointer-events-none opacity-0`: invisible and out of the tab order, but still in the
        // accessibility tree (the web keeps the separator mounted when the sidebar closes).
        return d.opacity(0.0);
    }
    let keys = on_event.clone();
    d = d.focusable(true).cursor(Cursor::ResizeColumn).on_key(move |s: &mut S, ev, tx| match SplitView::divider_event(
        ev,
    ) {
        Some(event) => {
            keys(s, event, tx);
            true
        }
        None => false,
    });
    let width = st.width;
    d.on_drag(move |s: &mut S, drag, tx| match drag.phase {
        Phase::Down => drag.data = width,
        Phase::Move => on_event(s, SplitEvent::Resize(drag.data + drag.dx), tx),
        Phase::Up => {
            // A cancelled drag puts the width back without persisting it.
            let event =
                if drag.cancelled() { SplitEvent::Resize(drag.data) } else { SplitEvent::Commit(drag.data + drag.dx) };
            on_event(s, event, tx);
        }
    })
}

/// `ScrollArea`: a vertical scroll viewport that always reserves the scrollbar gutter, so its
/// content width does not change when the content starts to overflow. For long lists use
/// [`scroll_area_rows`], which builds only the mounted rows.
pub fn scroll_area(key: &str, content: El) -> El {
    col()
        .key(key.to_owned())
        .grow(1.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .pr(SCROLLBAR_GUTTER)
        .child(content.w_full())
}

/// [`scroll_area`] over `count` virtual rows: row `i` keyed `row_key(s, i)` and built by
/// `build(s, i)` only while it is in the mounted window. Handlers in a row find their item by
/// its key, never by `i`; reveal a row with [`rune::Tx::scroll_into_view`].
pub fn scroll_area_rows<S: 'static>(
    key: &str,
    count: usize,
    estimated_row_height: f32,
    row_key: impl for<'a> Fn(&'a S, usize) -> Cow<'a, str> + 'static,
    build: impl Fn(&S, usize) -> El + 'static,
) -> El {
    scroll_area(
        key,
        col().key(format!("{key}-rows")).growth(GrowthSpec::default()).virtual_rows(
            count,
            estimated_row_height,
            row_key,
            build,
        ),
    )
}

/// A [`sidebar_list_item`] row's height (36) plus the 2 pt gap above it.
pub const SIDEBAR_ROW_ESTIMATE: f32 = 38.0;

/// `SidebarListGroup`: an optional small-strong tertiary title over `count` rows 2 px apart.
/// The rows are virtual (a sidebar holds hundreds of chats): row `i` is keyed `row_key(s, i)`
/// and built by `build(s, i)` only while it is in the mounted window, so the group must sit in
/// a scroll viewport ([`scroll_area`], or any `.scroll(..)` column). Handlers in a row find their chat by its key or id.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn sidebar_list_group<S: 'static>(
    key: &str,
    title: Option<&str>,
    count: usize,
    row_key: impl for<'a> Fn(&'a S, usize) -> Cow<'a, str> + 'static,
    build: impl Fn(&S, usize) -> El + 'static,
    p: &Pal,
    t: &crate::Type,
) -> El {
    let mut group = col().key(key.to_owned()).w_full();
    if let Some(title) = title {
        group = group.child(rune::text(title.to_owned()).font(t.small_strong).color(p.text3).px(10.0).mb(6.0));
    }
    // `gap-2px`.
    group.child(col().key(format!("{key}-rows")).w_full().gap(2.0).growth(GrowthSpec::default()).virtual_rows(
        count,
        SIDEBAR_ROW_ESTIMATE,
        row_key,
        build,
    ))
}

/// `SidebarListItem`: a 36 px row, radius control, list-hover / list-selection fills, no ring
/// (keyboard focus shows the selection fill), `aria-current="page"` when selected. `trailing`
/// carries the text it adds to the row's accessible name (the React button reads its content).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn sidebar_list_item<S: 'static>(
    key: &str,
    title: &str,
    icon: Option<&'static rune::Icon>,
    trailing: Option<(El, &str)>,
    selected: bool,
    disabled: bool,
    press: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &crate::Type,
) -> El {
    let rest = if selected { p.list_selection } else { crate::pal::CLEAR };
    let name = match &trailing {
        Some((_, extra)) if !extra.is_empty() => format!("{title} {extra}"),
        _ => title.to_owned(),
    };
    let mut item = row()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        // A `<button>`: the global button rule draws the 16 pt squircle over `rounded-control`.
        .button_shape()
        .fill(rest)
        .hover_fill(if selected { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .focusable(!disabled);
    if selected {
        item = item.current(rune::Current::Page);
    }
    if let Some(i) = icon {
        item = item.child(rune::icon(i, 18.0).color(p.text2));
    }
    item = item.child(rune::text(title.to_owned()).font(t.regular).color(p.text).truncate().grow(1.0).min_w(0.0));
    if let Some((trailing, _)) = trailing {
        item = item.child(row().items_center().gap(4.0).child(trailing));
    }
    // React doesn't dim a disabled row; it only stops taking presses.
    if disabled { item.disabled(true) } else { item.on_press(press).press_on_return() }
}

/// The sign over a message box while files are dragged over it (`composer.tsx:4116-4128`): the
/// popover's colour covers the draft, and the accent's 8% tint sits over that.
pub fn drop_to_attach(key: &'static str, p: &Pal, t: &Type) -> El {
    let whole = |el: El| el.absolute(0.0, 0.0).w_full().h_full().squircle(RADII.composer);
    whole(row().key(key).a11y_hidden())
        .items_center()
        .justify_center()
        .gap(8.0)
        .fill(p.popover)
        .child(whole(el()).fill(p.status(Tone::Accent).surface))
        .child(icon(&lucide::PAPERCLIP, 16.0).color(p.accent_text))
        .child(text("Drop to attach").font(t.small_strong).color(p.accent_text))
}
