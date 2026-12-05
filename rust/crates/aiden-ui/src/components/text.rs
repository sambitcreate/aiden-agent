//! Text and static chrome: `Text`, `Label`, `Kbd`, `Separator`, `Badge`, `Status`, `Callout`,
//! `EmptyState` (design.md 2.10).

use aiden_theme::generated::RADII;
use rune::{Color, El, TextStyle, col, el, icon, row, text};

use crate::pal::{Pal, Tone};
use crate::shape::ShapeExt;
use crate::typo::{Type, weight};

/// `Text` variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Heading1,
    Heading2,
    LargeStrong,
    Regular,
    Strong,
    Small,
    SmallStrong,
    Mini,
}

impl Step {
    /// The text style.
    pub fn style(self, t: &Type) -> TextStyle {
        match self {
            Step::Heading1 => t.heading1,
            Step::Heading2 => t.heading2,
            Step::LargeStrong => t.large_strong,
            Step::Regular => t.regular,
            Step::Strong => t.strong,
            Step::Small => t.small,
            Step::SmallStrong => t.small_strong,
            Step::Mini => t.mini,
        }
    }
}

/// `Text color`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Primary,
    Secondary,
    Tertiary,
    Red,
    Green,
    Warning,
    Accent,
}

impl Ink {
    pub fn color(self, p: &Pal) -> Color {
        match self {
            Ink::Primary => p.text,
            Ink::Secondary => p.text2,
            Ink::Tertiary => p.text3,
            Ink::Red => p.status(Tone::Red).ink,
            Ink::Green => p.status(Tone::Green).ink,
            Ink::Warning => p.status(Tone::Warning).ink,
            Ink::Accent => p.status(Tone::Accent).ink,
        }
    }
}

/// A run of text. `heading(level)` gives it the heading role.
pub fn styled(s: impl Into<String>, step: Step, ink: Ink, p: &Pal, t: &Type) -> El {
    text(s).font(step.style(t)).color(ink.color(p))
}

/// `<Text as="hN">`.
pub fn heading(s: impl Into<String>, level: u32, step: Step, p: &Pal, t: &Type) -> El {
    let s = s.into();
    styled(s.clone(), step, Ink::Primary, p, t).role("heading").level(level).label(s)
}

/// `Label`: `text-strong`, primary.
pub fn label(key: impl Into<String>, s: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(s).key(key).role("label").font(t.strong).color(p.text)
}

/// `Kbd`: a keycap on the control fill, `rounded-md px-1.5 py-0.5`. Its `font-sans text-mini`
/// utilities lose their family and size to the unlayered `:where(code, pre, kbd, samp)` rule, so
/// the cap draws in the code font at `--code-font-size`; that rule sets no line height, so
/// `text-mini`'s line height stays.
pub fn kbd(s: impl Into<String>, p: &Pal, t: &Type) -> El {
    let s = s.into();
    el().role("code")
        .label(s.clone())
        .px(6.0)
        .py(2.0)
        .radius(crate::shape::TAILWIND_RADIUS_MD)
        .fill(p.control)
        .child(text(s).font(t.code.lh(t.mini.line_height)).color(p.text2))
}

/// `Separator`: 1 px `border-separator`, horizontal (`data-orientation="horizontal"`).
pub fn separator(p: &Pal) -> El {
    el().role("separator").h(1.0).w_full().fill(p.separator)
}

/// `Badge` colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeColor {
    #[default]
    Gray,
    Green,
    Red,
    Blue,
    Warning,
}

/// `Badge`: a pill on a status surface with status text, never a border.
pub fn badge(s: impl Into<String>, color: BadgeColor, compact: bool, p: &Pal, t: &Type) -> El {
    let (surface, ink) = match color {
        BadgeColor::Gray => (p.control, p.text2),
        BadgeColor::Green => (p.status(Tone::Green).surface, p.status(Tone::Green).ink),
        BadgeColor::Red => (p.status(Tone::Red).surface, p.status(Tone::Red).ink),
        BadgeColor::Blue => (p.status(Tone::Accent).surface, p.status(Tone::Accent).ink),
        BadgeColor::Warning => (p.status(Tone::Warning).surface, p.status(Tone::Warning).ink),
    };
    let (min_h, px, gap, font) = if compact {
        (18.0, 6.0, 4.0, TextStyle { weight: weight::MEDIUM, ..t.mini })
    } else {
        (24.0, 8.0, 6.0, t.small_strong)
    };
    row()
        .items_center()
        .min_h(min_h)
        .px(px)
        .py(2.0)
        .gap(gap)
        .circle()
        .fill(surface)
        .child(text(s).font(font).color(ink).nowrap())
}

/// `Status`: a pill; `error` takes the red surface.
pub fn status(s: impl Into<String>, error: bool, p: &Pal, t: &Type) -> El {
    let (surface, ink) =
        if error { (p.status(Tone::Red).surface, p.status(Tone::Red).ink) } else { (p.control, p.text2) };
    row()
        .role("status")
        .items_center()
        .min_h(24.0)
        .px(8.0)
        .circle()
        .fill(surface)
        .child(text(s).font(t.small_strong).color(ink))
}

/// `Callout`: radius card, fill well (or a status surface), p 12, gap 4; `role=alert` on error.
pub fn callout(title: impl Into<String>, body: Option<String>, tone: Option<Tone>, p: &Pal, t: &Type) -> El {
    let fill = tone.map_or(p.well, |tone| p.status(tone).surface);
    let mut c =
        col().radius(RADII.card).fill(fill).padding(12.0).gap(4.0).child(text(title).font(t.strong).color(p.text));
    if tone == Some(Tone::Red) {
        c = c.role("alert");
    }
    if let Some(b) = body {
        c = c.child(text(b).font(t.small).color(p.text2));
    }
    c
}

/// `EmptyState`: centred, px 24 py 40 (inline py 24).
pub fn empty_state(
    title: impl Into<String>,
    description: Option<String>,
    action: Option<El>,
    inline: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let mut c = col()
        .role("status")
        .items_center()
        .px(24.0)
        .py(if inline { 24.0 } else { 40.0 })
        .child(text(title).font(t.strong).color(p.text));
    if let Some(d) = description {
        c = c.child(text(d).font(t.small).color(p.text2).mt(4.0).max_w(384.0));
    }
    if let Some(a) = action {
        c = c.child(a.mt(16.0));
    }
    c
}

/// `ErrorBoundaryView`: heading1 (not a heading role), secondary message, the diagnostic
/// reference when one was recorded, and the retry button; `gap 12 p 32`, centred.
pub fn error_view(reference: Option<&str>, retry: El, p: &Pal, t: &Type) -> El {
    let mut view = col()
        .items_center()
        .justify_center()
        .gap(12.0)
        .padding(32.0)
        .child(styled("Something went wrong", Step::Heading1, Ink::Primary, p, t))
        .child(
            styled(
                "Aiden Agent could not render this screen. Try again or open Diagnostics in Settings.",
                Step::Regular,
                Ink::Secondary,
                p,
                t,
            )
            .wrap()
            .align(rune::Align::Center),
        );
    if let Some(reference) = reference {
        view = view.child(styled(format!("Reference {reference}"), Step::Regular, Ink::Secondary, p, t));
    }
    view.child(retry)
}

/// An icon in an ink.
pub fn glyph(i: &'static rune::Icon, size: f32, ink: Color) -> El {
    icon(i, size).color(ink)
}
