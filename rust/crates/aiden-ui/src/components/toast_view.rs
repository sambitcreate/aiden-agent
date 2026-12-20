//! The `ToastStack` view: radius card, popover fill, toast shadow, no border, width 356, top
//! centre at offset 52; placements come from [`crate::toast::ToastStack::placements`]. Each toast
//! is Sonner's styled toast under Aiden's `richColors` overrides (styles.css 2065-2126): padding
//! 16, gap 6, 13 px text (title 500, description 400 in primary ink), a 16 pt kind icon, and the
//! action drawn as the small filled `Button`.

use aiden_theme::generated::{RADII, SONNER};
use rune::{Curve, Easing, El, Transition, col, el, icon, row, text};

use crate::components::button::{Button, Size, Variant};
use crate::motion::Motion;
use crate::pal::{Pal, to_shadow};
use crate::toast::{ToastKind, ToastStack};
use crate::typo::Type;

/// Sonner's toast font size (`[data-sonner-toast] { font-size: 13px }`).
pub const TOAST_FONT_SIZE: f32 = 13.0;
/// Sonner's `transform 400ms, opacity 400ms` (CSS `ease`).
const SONNER_MS: f32 = 400.0;

/// The glyph Sonner draws for a kind (`richColors` keeps them in the toast's ink).
pub fn kind_icon(kind: ToastKind) -> Option<&'static rune::Icon> {
    match kind {
        ToastKind::Success => Some(&aiden_icons::lucide::CIRCLE_CHECK),
        ToastKind::Error => Some(&aiden_icons::lucide::CIRCLE_ALERT),
        ToastKind::Warning => Some(&aiden_icons::lucide::TRIANGLE_ALERT),
        ToastKind::Info => Some(&aiden_icons::lucide::INFO),
        ToastKind::Normal | ToastKind::Loading => None,
    }
}

/// Sonner's `max-width: 600px` breakpoint, below which a toaster uses its `mobileOffset`s.
const SONNER_MOBILE_BREAKPOINT: f32 = 600.0;

/// Where a [`toaster_at`] sits: Sonner's `position` and `offset`, plus `mobileOffset`
/// (`bottom`/`top`, `left`, `right`) for windows at most 600 points wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToasterPlacement {
    /// `position="bottom-center"` (otherwise `top-center`).
    pub bottom: bool,
    /// `offset`: the distance from the window's top (or bottom) edge.
    pub offset: f32,
    /// `mobileOffset`: `(edge, left, right)`.
    pub mobile_offset: Option<(f32, f32, f32)>,
}

impl ToasterPlacement {
    /// The main window's `<Toaster />`: top centre at offset 52.
    pub const TOP_CENTER: Self = Self { bottom: false, offset: SONNER.offset, mobile_offset: None };
}

/// The toaster at the top centre of a `viewport_w`-wide window. `on_action(id, action_id)` runs
/// a toast's action; the caller dismisses the toast, as Sonner does after an action click.
pub fn toaster<S: 'static>(
    stack: &ToastStack,
    viewport_w: f32,
    on_action: super::ToastActionHandler<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    toaster_at(stack, (viewport_w, 0.0), ToasterPlacement::TOP_CENTER, on_action, m, p, t)
}

/// [`toaster`] at `placement` in a `viewport`-sized window. A bottom toaster mirrors Sonner's
/// stack: the front toast rests `offset` above the bottom edge, the ones behind peek (or, when
/// expanded, stack) above it, and a new toast slides up from below.
pub fn toaster_at<S: 'static>(
    stack: &ToastStack,
    viewport: (f32, f32),
    placement: ToasterPlacement,
    on_action: super::ToastActionHandler<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let (viewport_w, viewport_h) = viewport;
    // `@media (max-width: 600px)`: the toaster starts at the left mobile offset, and each toast
    // spans the window less both side offsets. When no explicit `mobile_offset` is provided,
    // still clamp the width and horizontal offset inside narrow viewports (16 pt side margin) so
    // toasts never clip off 600 px / 390 px windows.
    let (x, width, edge) = match placement.mobile_offset {
        Some((edge, left, right)) if viewport_w <= SONNER_MOBILE_BREAKPOINT => {
            (left, (viewport_w - left - right).max(0.0), edge)
        }
        _ => {
            let w = SONNER.width.min((viewport_w - 32.0).max(0.0));
            (((viewport_w - w) / 2.0).max(0.0), w, placement.offset)
        }
    };
    let root_y = if placement.bottom { viewport_h - edge } else { edge };
    let toast_font_size = TOAST_FONT_SIZE * (t.regular.size / 14.0);
    let sized = |mut style: rune::TextStyle, lh: f32| {
        style.size = toast_font_size;
        style.lh(toast_font_size * lh)
    };
    // `[data-title]`: 500, line height 1.5; `[data-description]`: 400, 1.4.
    let title_style = sized(t.strong, 1.5);
    let description_style = sized(t.regular, 1.4);
    let sonner = if m.reduced {
        crate::components::overlay::lands_at_once()
    } else {
        rune::Anim::new(Curve::tween(SONNER_MS / 1000.0, Easing::cubic(0.25, 0.1, 0.25, 1.0)))
    };
    let mut root = el().key("toaster").absolute(x, root_y).w(width);
    // Behind toasts first, so the front one paints on top (Sonner's z-index by index).
    for place in stack.placements().into_iter().filter(|pl| pl.visible).rev() {
        let Some(spec) = stack.spec(place.id) else { continue };
        // Collapsed behind toasts keep their card and hide only their content.
        let content = if place.content_visible { 1.0 } else { 0.0 };
        let mut body =
            col().gap(2.0).grow(1.0).min_w(0.0).child(text(spec.title.clone()).font(title_style).color(p.text).wrap());
        if let Some(d) = &spec.description {
            body = body.child(text(d.clone()).font(description_style).color(p.text).wrap());
        }
        // A bottom toaster grows upward from its edge.
        let (card_y, enter_dy) =
            if placement.bottom { (-(place.y + place.height), place.height) } else { (place.y, -place.height) };
        let mut card = row()
            .key(format!("toast-{}", place.id.0))
            .role("status")
            .absolute(0.0, card_y)
            .w(width)
            .min_h(place.height)
            .scale(place.scale)
            .radius(RADII.card)
            .fill(p.popover)
            .padding(16.0)
            .gap(6.0)
            .items_center()
            // Sonner slides a toast in from its edge (`translateY(∓100%)`) and fades it.
            .transition(if m.reduced {
                Transition::opacity()
            } else {
                Transition::offset(0.0, enter_dy).combined(Transition::opacity())
            })
            .transition_motion(sonner, sonner);
        for s in p.elevation.toast {
            card = card.box_shadow(to_shadow(s));
        }
        if let Some(glyph) = kind_icon(spec.kind) {
            card = card.child(el().size(16.0, 16.0).opacity(content).child(icon(glyph, 16.0).color(p.text)));
        }
        card = card.child(body.opacity(content));
        if let Some(a) = &spec.action {
            let (run, id, action) = (on_action.clone(), place.id, a.id.clone());
            card = card.child(
                Button::new(format!("toast-{}-action", place.id.0), a.label.clone())
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .reduced(m.reduced)
                    .on_press(move |s: &mut S, tx| run(s, id, &action, tx))
                    .build(p, t)
                    .opacity(content),
            );
        }
        root = root.child(card);
    }
    root
}
