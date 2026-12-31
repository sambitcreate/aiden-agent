//! Selection controls (design.md 2.10): `Switch` 40×24, `Checkbox` 16², `Radio` 16 circle,
//! `RadioChoiceCard`, `Segmented`, `Tabs`, `Slider`, `Progress`. Selection controls are never
//! button squircles.

use std::rc::Rc;

use aiden_theme::generated::RADII;
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};

use crate::components::button::control_shadows;
use crate::focus::FocusExt;
use crate::pal::Pal;
use crate::shape::ShapeExt;
use crate::typo::Type;

/// `<Check strokeWidth={3} />`: the mark of check boxes (`ui-primitives.tsx:155`) and theme tiles.
pub(crate) static BOLD_CHECK: rune::Icon = rune::Icon {
    name: "check-bold",
    view: 24.0,
    body: r#"<path d="M20 6 9 17l-5-5" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// A shared single-choice callback.
type Select<S> = Rc<dyn Fn(&mut S, &str)>;

fn pressed_shadows(p: &Pal) -> Vec<rune::Shadow> {
    p.shadows_for(p.elevation.control_pressed)
}

fn with_shadows(mut e: El, shadows: Vec<rune::Shadow>) -> El {
    for s in shadows {
        e = e.box_shadow(s);
    }
    e
}

/// `Switch` track size.
pub const SWITCH_TRACK: (f32, f32) = (40.0, 24.0);
/// `Switch` thumb diameter.
pub const SWITCH_THUMB: f32 = 20.0;

/// `Switch`: `role=switch`, track 40×24 pill, thumb 20 translating 2 → 18.
pub fn switch<S: 'static>(key: &str, label: &str, on: bool, toggle: impl Fn(&mut S) + 'static, p: &Pal) -> El {
    let (w, h) = SWITCH_TRACK;
    let track = if on { p.fill_accent.rest } else { p.control_hover };
    let thumb_x = if on { 18.0 } else { 2.0 };
    let thumb = with_shadows(
        el().key(format!("{key}-thumb")).absolute(thumb_x, 2.0).size(SWITCH_THUMB, SWITCH_THUMB).circle().fill(if on {
            p.fill_accent.foreground
        } else {
            rune::Color::WHITE
        }),
        control_shadows(p),
    );
    let base = el()
        .key(key.to_owned())
        .role("switch")
        .label(label.to_owned())
        .checked(on)
        .focusable(true)
        .size(w, h)
        .circle()
        .fill(track)
        .hover_fill(if on { p.fill_accent.hover } else { p.control_active })
        // `focus-visible:bg-control-active`, checked `focus-visible:bg-fill-accent-hover`.
        .focus_fill(if on { p.fill_accent.hover } else { p.control_active })
        .focus_default(p)
        .child(thumb)
        .on_press(toggle)
        // A `<button role="switch">` flips on Return as well as Space.
        .press_on_return();
    with_shadows(base, if on { control_shadows(p) } else { pressed_shadows(p) })
}

/// `Checkbox`: a 16² `rounded-md` box beside a `text-small` label; the label click toggles too.
/// Unchecked is `bg-control-hover shadow-control-pressed` with a `control-active` hover; checked
/// is the accent fill with `shadow-control`. The keyboard ring is on the box. Disabled dims the
/// box only (`disabled:opacity-45` on the Radix root), never the label.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn checkbox<S: 'static>(
    key: &str,
    label: &str,
    on: bool,
    disabled: bool,
    toggle: impl Fn(&mut S) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut bx = el()
        .key(format!("{key}-box"))
        .size(16.0, 16.0)
        .radius(crate::shape::TAILWIND_RADIUS_MD)
        .fill(if on { p.fill_accent.rest } else { p.control_hover })
        .focus_default(p);
    if on {
        bx = with_shadows(
            bx.child(rune::icon(&BOLD_CHECK, 12.0).color(p.fill_accent.foreground)).items_center().justify_center(),
            control_shadows(p),
        );
    } else {
        bx = with_shadows(bx, pressed_shadows(p));
        if !disabled {
            bx = bx.hover_fill(p.control_active);
        }
    }
    if disabled {
        bx = bx.opacity(crate::components::DISABLED_OPACITY);
    }
    let r = row()
        .key(key.to_owned())
        .role("checkbox")
        .label(label.to_owned())
        .checked(on)
        .items_center()
        .gap(8.0)
        .child(bx)
        .child(text(label.to_owned()).font(t.small).color(p.text).min_w(0.0));
    if disabled { r.disabled(true) } else { r.focusable(true).on_press(toggle) }
}

/// One radio-like option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

impl Choice {
    pub fn new(value: &str, label: &str) -> Self {
        Self { value: value.to_owned(), label: label.to_owned() }
    }
}

/// The key of option `value` in a group keyed `group`.
pub fn option_key(group: &str, value: &str) -> String {
    format!("{group}-{value}")
}

/// Radix's `onValueChange` runs on a change only: choosing the option already shown does nothing.
fn on_change<S: 'static>(value: &str, select: impl Fn(&mut S, &str) + 'static) -> Select<S> {
    let value = value.to_owned();
    Rc::new(move |s, next| {
        if next != value {
            select(s, next);
        }
    })
}

/// Radix's roving keys: arrows (looping) and Home/End move focus and selection.
fn roving<S: 'static>(
    group: Rc<str>,
    values: Rc<[String]>,
    index: usize,
    horizontal_only: bool,
    select: Select<S>,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s, ev, tx| {
        let n = values.len();
        if n == 0 || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        let next = match ev.key {
            Key::Right => (index + 1) % n,
            Key::Down if !horizontal_only => (index + 1) % n,
            Key::Left => (index + n - 1) % n,
            Key::Up if !horizontal_only => (index + n - 1) % n,
            Key::Home => 0,
            Key::End => n - 1,
            _ => return false,
        };
        let value = &values[next];
        select(s, value);
        tx.focus(option_key(&group, value), true);
        true
    }
}

/// Radix's roving keys for a radio group a feature lays out itself: option `index` of `values`,
/// keyed by [`option_key`] in the group keyed `group`.
pub fn radio_roving<S: 'static>(
    group: &str,
    values: &[String],
    index: usize,
    select: impl Fn(&mut S, &str) + 'static,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    roving(group.into(), values.into(), index, false, Rc::new(select))
}

/// `Segmented`: a labelled radiogroup of 28 px items on a control track (p 2, gap 2).
pub fn segmented<S: 'static>(
    key: &str,
    label: &str,
    options: &[Choice],
    value: &str,
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    segments(key, label, options, value, on_change(value, select), false, p, t)
}

/// `Segmented whole`: no label is ever cut. The items sit closer, share the track's width and
/// outgrow it when they must, so put the track in a strip that scrolls.
pub fn segmented_whole<S: 'static>(
    key: &str,
    label: &str,
    options: &[Choice],
    value: &str,
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    segments(key, label, options, value, on_change(value, select), true, p, t)
}

#[allow(clippy::too_many_arguments, reason = "the shared body of two controls")]
fn segments<S: 'static>(
    key: &str,
    label: &str,
    options: &[Choice],
    value: &str,
    select: Select<S>,
    whole: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let group: Rc<str> = key.into();
    let values: Rc<[String]> = options.iter().map(|o| o.value.clone()).collect();
    let mut track = row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label.to_owned())
        .radius(RADII.control)
        .fill(p.control)
        .padding(2.0)
        .gap(2.0)
        // Radix's roving tabindex: Tab reaches the checked option only.
        .focus_group();
    for (i, o) in options.iter().enumerate() {
        let checked = o.value == value;
        let sel = select.clone();
        let v = o.value.clone();
        let mut item = el()
            .key(option_key(key, &o.value))
            .role("radio")
            .label(o.label.clone())
            .checked(checked)
            .focus_selected(checked)
            .focusable(true)
            .h(28.0)
            .px(if whole { 6.0 } else { 12.0 })
            .items_center()
            .justify_center()
            .radius(RADII.menu)
            .fill(if checked { p.popover } else { crate::pal::CLEAR })
            .focus_default(p)
            .child(text(o.label.clone()).font(t.button).color(if checked { p.text } else { p.text2 }))
            .on_press(move |s: &mut S| sel(s, &v))
            .on_key(roving(group.clone(), values.clone(), i, false, select.clone()));
        if checked {
            item = with_shadows(item, control_shadows(p));
        }
        track = track.child(if whole { item.grow(1.0) } else { item });
    }
    track
}

/// `Tabs`: h 28 radius menu px 12 small secondary triggers; selection follows focus; loops.
pub fn tabs<S: 'static>(
    key: &str,
    label: &str,
    items: &[Choice],
    value: &str,
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let select = on_change(value, select);
    let group: Rc<str> = key.into();
    let values: Rc<[String]> = items.iter().map(|o| o.value.clone()).collect();
    let mut list = row().key(key.to_owned()).role("tablist").label(label.to_owned()).gap(4.0).focus_group();
    for (i, o) in items.iter().enumerate() {
        let selected = o.value == value;
        let sel = select.clone();
        let v = o.value.clone();
        list = list.child(
            el().key(option_key(key, &o.value))
                .role("tab")
                .label(o.label.clone())
                // `aria-selected` only: a tab is never checked.
                .focus_selected(selected)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .button_shape()
                .fill(if selected { p.control } else { crate::pal::CLEAR })
                .hover_fill(p.control)
                .focus_default(p)
                .child(text(o.label.clone()).font(t.button).color(if selected { p.text } else { p.text2 }))
                .on_press(move |s: &mut S| sel(s, &v))
                .on_key(roving(group.clone(), values.clone(), i, true, select.clone())),
        );
    }
    list
}

/// A `RadioGroup` item: an empty 16 px well (`bg-control-hover`, `hover:bg-control-active`,
/// `shadow-control-pressed`) when unchecked, and `bg-fill-accent` (`shadow-control`) with the
/// 6 px `fill-accent-foreground` dot when checked; no border, ring or outline.
pub fn radio_dot(checked: bool, p: &Pal) -> El {
    let shadows = if checked { control_shadows(p) } else { pressed_shadows(p) };
    let mut d = with_shadows(
        el().size(16.0, 16.0)
            .circle()
            .fill(if checked { p.fill_accent.rest } else { p.control_hover })
            .hover_fill(if checked { p.fill_accent.rest } else { p.control_active })
            .items_center()
            .justify_center(),
        shadows,
    );
    if checked {
        d = d.child(el().size(6.0, 6.0).circle().fill(p.fill_accent.foreground));
    }
    d
}

/// One `RadioChoiceCard`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceCard {
    pub value: String,
    pub title: String,
    pub description: String,
    pub badge: Option<(String, crate::components::text::BadgeColor)>,
}

/// A `RadioGroup` of `RadioChoiceCard`s: clicking anywhere on a card (its label) selects it.
pub fn radio_cards<S: 'static>(
    key: &str,
    label: &str,
    cards: &[ChoiceCard],
    value: &str,
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    radio_cards_with_disabled(key, label, cards, value, &[], select, p, t)
}

/// [`radio_cards`] with a set of disabled card values (`disabled: &[&str]`).
#[allow(clippy::too_many_arguments, reason = "additive companion to radio_cards")]
pub fn radio_cards_with_disabled<S: 'static>(
    key: &str,
    label: &str,
    cards: &[ChoiceCard],
    value: &str,
    disabled_values: &[&str],
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let cards = cards.iter().map(|card| (card, None, disabled_values.contains(&card.value.as_str()))).collect();
    cards_group(CardGroup { key, label, value, cards }, on_change(value, select), p, t)
}

/// [`radio_cards`] with a glyph on a control tile after each card's dot, as the Gemini access
/// choices have.
pub fn radio_cards_with_icons<S: 'static>(
    key: &str,
    label: &str,
    cards: &[(ChoiceCard, &'static rune::Icon)],
    value: &str,
    select: impl Fn(&mut S, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let cards = cards.iter().map(|(card, glyph)| (card, Some(*glyph), false)).collect();
    cards_group(CardGroup { key, label, value, cards }, on_change(value, select), p, t)
}

/// What a group of radio cards shows: each card with its glyph and whether it is disabled.
struct CardGroup<'a> {
    key: &'a str,
    label: &'a str,
    value: &'a str,
    cards: Vec<(&'a ChoiceCard, Option<&'static rune::Icon>, bool)>,
}

fn cards_group<S: 'static>(group: CardGroup<'_>, select: Select<S>, p: &Pal, t: &Type) -> El {
    let CardGroup { key, label, value, cards } = group;
    let group: Rc<str> = key.into();
    let enabled_values: Rc<[String]> =
        cards.iter().filter(|(_, _, disabled)| !disabled).map(|(c, ..)| c.value.clone()).collect();
    let mut g = col().key(key.to_owned()).role("radiogroup").label(label.to_owned()).w_full().gap(4.0).focus_group();
    let mut enabled_idx = 0usize;
    for (c, glyph, disabled) in cards {
        let checked = c.value == value;
        let sel = select.clone();
        let v = c.value.clone();
        // The accessible name reads the whole card, as the React label does: title, badge, description.
        let name = match &c.badge {
            Some((b, _)) => format!("{} {b} {}", c.title, c.description),
            None => format!("{} {}", c.title, c.description),
        };
        let mut title = row().gap(8.0).items_center().child(text(c.title.clone()).font(t.strong).color(p.text));
        if let Some((b, color)) = &c.badge {
            title = title.child(crate::components::text::badge(b.clone(), *color, true, p, t));
        }
        let mut card = row()
            .key(option_key(key, &c.value))
            .role("radio")
            .label(name)
            .checked(checked)
            .focus_selected(checked && !disabled)
            .w_full()
            .gap(12.0)
            .px(14.0)
            .py(12.0)
            .radius(RADII.card)
            .fill(if checked { p.list_selection } else { p.well })
            .child(radio_dot(checked, p).mt(if glyph.is_none() { 2.0 } else { 8.0 }))
            .children(glyph.map(|glyph| {
                el().size(32.0, 32.0)
                    .items_center()
                    .justify_center()
                    .radius(RADII.control)
                    .fill(p.control)
                    .a11y_hidden()
                    .child(rune::icon(glyph, 16.0).color(p.text2))
            }))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(title)
                    .child(text(c.description.clone()).font(t.small).color(p.text2).wrap()),
            );
        if disabled {
            card = card.disabled(true).opacity(crate::components::DISABLED_OPACITY);
        } else {
            let idx = enabled_idx;
            enabled_idx += 1;
            card = card
                .focusable(true)
                .hover_fill(if checked { p.list_selection } else { p.list_hover })
                .focus_default(p)
                .on_press(move |s: &mut S| sel(s, &v))
                .on_key(roving(group.clone(), enabled_values.clone(), idx, false, select.clone()));
        }
        g = g.child(card);
    }
    g
}

/// `Slider` (`ui-primitives.tsx:175-197`): a column (`gap 6`) of a label row (`text-small`:
/// secondary label, primary tabular value, `valueLabel ?? value`) over a full-width 20 pt root
/// holding a 4 pt control track, the accent range and a 16 pt popover thumb (the `slider`, named
/// by `label`); arrows step. Disabled dims the root to .45.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn slider<S: 'static>(
    key: &str,
    label: &str,
    value: f64,
    (min, max, step): (f64, f64, f64),
    value_label: Option<&str>,
    disabled: bool,
    set: impl Fn(&mut S, f64) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let ratio = if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let shown = value_label.map_or_else(|| js_number(value), str::to_owned);
    let mut thumb = with_shadows(
        el().key(key.to_owned())
            .role("slider")
            .label(label.to_owned())
            .range_value(value, min, max)
            .range_step(step)
            .focusable(!disabled)
            .size(16.0, 16.0)
            .circle()
            .fill(p.popover)
            .focus_default(p),
        control_shadows(p),
    );
    if disabled {
        thumb = thumb.disabled(true);
    } else {
        thumb = thumb
            .on_step(move |s: &mut S, dir: i32, _tx: &mut Tx| set(s, (value + f64::from(dir) * step).clamp(min, max)));
    }
    let track = el()
        .key(format!("{key}-track"))
        .w_full()
        .h(4.0)
        .circle()
        .fill(p.control)
        .clip_rounded(RADII.pill)
        .child(el().key(format!("{key}-range")).w_frac(ratio).h(4.0).circle().fill(p.accent));
    // The thumb sits at `ratio` of the free width: flex shares split it ratio : 1 − ratio.
    let thumb_row =
        row().absolute(0.0, 2.0).w_full().h(16.0).child(el().grow(ratio)).child(thumb).child(el().grow(1.0 - ratio));
    let mut root = row().key(format!("{key}-root")).w_full().h(20.0).items_center().child(track).child(thumb_row);
    if disabled {
        root = root.opacity(super::DISABLED_OPACITY);
    }
    col().key(format!("{key}-field")).w_full().min_w(0.0).gap(6.0).children([
        row()
            .justify_between()
            .gap(8.0)
            .child(text(label.to_owned()).font(t.small).color(p.text2))
            .child(text(shown).font(t.small.features(crate::typo::TABULAR)).color(p.text)),
        root,
    ])
}

/// A number as JavaScript prints it in a template (`{value}`) for the values a slider takes.
fn js_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v}") }
}

/// `Progress`: a full-width 4 pt named progressbar; the indicator is scaled by `value/100`
/// (`scaleX`), or indeterminate (no value): a third of the track at opacity .6.
pub fn progress(key: &str, label: &str, value: Option<f64>, p: &Pal) -> El {
    let mut bar = el()
        .key(key.to_owned())
        .role("progressbar")
        .label(label.to_owned())
        .w_full()
        .h(4.0)
        .circle()
        .fill(p.control)
        .clip_rounded(RADII.pill);
    if let Some(v) = value {
        bar = bar.range_value(v, 0.0, 100.0);
    }
    // `scaleX(ratio)` from the left edge: Rune scales uniformly, so the indicator's width carries
    // the ratio instead.
    let indicator = el().key(format!("{key}-indicator")).h(4.0).circle().fill(p.accent);
    let indicator = match value {
        Some(v) => indicator.w_frac((v / 100.0).clamp(0.0, 1.0) as f32),
        None => indicator.w_frac(1.0 / 3.0).opacity(0.6),
    };
    bar.child(indicator)
}

/// `Progress`'s indicator transform, as the React style writes it.
pub fn progress_transform(value: Option<f64>) -> Option<String> {
    value.map(|v| format!("scaleX({})", (v / 100.0).clamp(0.0, 1.0)))
}
