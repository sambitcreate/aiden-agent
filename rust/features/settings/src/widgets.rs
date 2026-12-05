//! Small pieces the pages share: the page heading (`.settings-page-heading`, `styles.css:1252`),
//! section headings, Radix-style roving radios and colour helpers.

use std::rc::Rc;

use aiden_theme::{Rgba, ShadowSpec};
use aiden_ui::Pal;
use aiden_ui::pal::to_shadow;
use rune::{El, Key, KeyEvent, Tx, col, text};

use crate::Look;

/// `.settings-page-heading`: margin 0 4 26; `h1` at `clamp(20, s·1.85, 32)`, 600, −0.025em,
/// line height 1.25; the description `text-small`, secondary, line height 1.5, 6 below.
pub fn page_heading(key: &str, title: &str, description: Option<&str>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut heading = col().key(key.to_owned()).mx(4.0).mb(26.0).child(
        text(title.to_owned()).role("heading").level(1).label(title.to_owned()).font(t.settings_h1).color(p.text),
    );
    if let Some(d) = description {
        heading = heading.child(text(d.to_owned()).font(t.small.lh(t.small.size * 1.5)).color(p.text2).mt(6.0).wrap());
    }
    heading
}

/// A section `h2` (`.appearance-theme-section > h2`): `text-strong` 600, margin 0 4 12.
pub fn section_heading(key: &str, title: &str, look: &Look) -> El {
    text(title.to_owned())
        .key(key.to_owned())
        .role("heading")
        .level(2)
        .label(title.to_owned())
        .font(look.t.settings_group)
        .color(look.p.text)
        .mx(4.0)
        .mb(12.0)
}

/// An `#RRGGBB` colour as a Rune colour (transparent when it doesn't parse).
pub fn hex_color(hex: &str) -> rune::Color {
    let [r, g, b] = aiden_theme::color::hex_to_rgb(hex);
    if r.is_nan() || g.is_nan() || b.is_nan() {
        return aiden_ui::pal::CLEAR;
    }
    aiden_ui::pal::to_color(Rgba::rgb(r as u8, g as u8, b as u8))
}

/// Adds every layer of a `box-shadow`.
pub fn with_shadows(mut e: El, layers: &[ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}

/// Selects a radio value.
pub type SelectValue<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;
/// Opens a Settings section.
pub type SelectSection<S> = Rc<dyn Fn(&mut S, aiden_settings_core::SettingsSection, &mut Tx)>;

/// The key of option `value` in radio group `group`.
pub fn option_key(group: &str, value: &str) -> String {
    format!("{group}-{value}")
}

/// `handleRadioNavigation` (`radio-navigation.ts`): arrows move and select (looping), Home and
/// End jump; focus follows the choice.
pub fn roving<S: 'static>(
    group: &str,
    values: Rc<[String]>,
    index: usize,
    select: SelectValue<S>,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    let group: Rc<str> = group.into();
    move |s, ev, tx| {
        let n = values.len();
        if n == 0 || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        let next = match ev.key {
            Key::Right | Key::Down => (index + 1) % n,
            Key::Left | Key::Up => (index + n - 1) % n,
            Key::Home => 0,
            Key::End => n - 1,
            _ => return false,
        };
        let value = values[next].clone();
        select(s, &value, tx);
        tx.focus(option_key(&group, &value), true);
        true
    }
}

/// The palette's ink for a selected or resting choice label.
pub fn choice_ink(p: &Pal, checked: bool) -> rune::Color {
    if checked { p.text } else { p.text2 }
}

/// CSS `color-mix(in srgb, from, to t)`: `t` of the way from `from` to `to`, mixed in gamma
/// sRGB as CSS does (Rune's `Color::mix` mixes linear light).
pub fn srgb_mix(from: rune::Color, to: rune::Color, t: f32) -> rune::Color {
    fn encode(c: f32) -> f32 {
        if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
    }
    fn decode(c: f32) -> f32 {
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }
    let m = |a: f32, b: f32| decode(encode(a) + (encode(b) - encode(a)) * t);
    rune::Color { r: m(from.r, to.r), g: m(from.g, to.g), b: m(from.b, to.b), a: from.a + (to.a - from.a) * t }
}

/// A settings `Field` row (`.settings-page .settings-field`): the `aiden_ui` field with its
/// description wrapping inside its column, as the React description does (`aiden_ui`'s
/// `field` draws it on one line).
pub fn field(
    key: &str,
    label: &str,
    description: Option<&str>,
    control: El,
    layout: aiden_ui::components::settings::FieldLayout,
    look: &Look,
) -> El {
    use aiden_theme::generated::SETTINGS;
    use aiden_ui::components::settings::FieldLayout;
    let (p, t) = (&look.p, &look.t);
    let mut copy = col().min_w(0.0).child(
        rune::row().items_center().gap(6.0).child(text(label.to_owned()).font(t.strong_plain).color(p.text).min_w(0.0)),
    );
    if let Some(d) = description {
        copy = copy.child(text(d.to_owned()).font(t.small).color(p.text2).mt(2.0).wrap());
    }
    let base = match layout {
        FieldLayout::Trailing => {
            rune::row().items_center().child(copy.grow(1.0)).child(rune::row().justify_end().child(control))
        }
        // `minmax(0,1fr) minmax(0,1fr)`.
        FieldLayout::Split => rune::row()
            .equal_columns(2)
            .items_center()
            .child(copy)
            .child(rune::row().min_w(0.0).justify_end().child(control.w_full())),
        FieldLayout::Vertical => col().child(copy).child(control.w_full()),
    };
    base.key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
}
