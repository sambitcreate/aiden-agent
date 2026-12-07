//! `.agent-thinking-shimmer` (`styles.css`): a bright band sweeps across a secondary label.
//!
//! The CSS paints a 240%-wide gradient behind clipped text and slides it from 140% to −40% over
//! 1.8 s (ease-in-out), bright `--text-primary` at its middle, `--text-secondary` from 38% and
//! 62% out. Here a window as wide as the bright band (0.576 of the label) slides across the
//! label with a primary-coloured copy that slides back inside it, so the copy stays on the label.
//! Under Reduce Motion, and while paused (scrolled away or window hidden), the label is static.

use aiden_ui::Pal;
use rune::{Easing, El, LoopSpec, TextStyle, el, row, text};

/// `aiden-thinking-shimmer` period.
pub const SHIMMER_PERIOD_S: f64 = 1.8;
/// The bright band's width as a share of the label (the gradient's 38%–62% of 240%).
const BAND: f32 = 0.24 * 2.4;
/// Where the band's left edge starts and ends, in label widths (from `140%` and `−40%`).
const START: f32 = -0.76 - BAND / 2.0;
const END: f32 = 1.76 - BAND / 2.0;

/// Whether the sweep runs.
pub fn shimmer_running(active: bool, paused: bool, reduced: bool) -> bool {
    active && !paused && !reduced
}

/// The label width the band is sized from (the system font's average advance is about 0.55 em).
pub fn estimate_width(label: &str, font: &TextStyle) -> f32 {
    label.chars().count() as f32 * font.size * 0.55
}

/// A label that shimmers while `active`. Keyed `{key}-shimmer` while the sweep is mounted.
pub fn shimmer_label(key: &str, label: &str, active: bool, paused: bool, font: TextStyle, p: &Pal) -> El {
    shimmer_label_with_find(key, label, active, paused, font, p, None)
}

/// [`shimmer_label`] with Find-in-chat painting: the visible copy is painted, the sweep's
/// `a11y_hidden` duplicate never is, so a search counts the label once.
pub fn shimmer_label_with_find(
    key: &str,
    label: &str,
    active: bool,
    paused: bool,
    font: TextStyle,
    p: &Pal,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let base = crate::chat_find_bar::painted(find, text(label.to_owned()).font(font).color(p.text2).nowrap());
    if !active {
        return base.key(key.to_owned());
    }
    if paused {
        return row().key(format!("{key}-shimmer")).child(base);
    }
    let lit = text(label.to_owned()).font(font).color(p.text).nowrap();
    shimmer_over(key, base, lit, estimate_width(label, &font))
}

/// The sweep over any line: `base` drawn in `--text-secondary`, and `lit`, the same line in
/// `--text-primary`, shown through a band `width` wide that crosses it. Returns a row keyed
/// `{key}-shimmer` whose band is keyed `{key}-sheen`. Callers decide whether it runs
/// ([`shimmer_running`]); a paused or reduced line is just `base`.
pub fn shimmer_over(key: &str, base: El, lit: El, width: f32) -> El {
    let w = width.max(1.0);
    let band = (w * BAND).max(1.0);
    let spec = |a: f32, b: f32| LoopSpec::slide(SHIMMER_PERIOD_S, [a, 0.0], [b, 0.0]).easing(Easing::EASE_IN_OUT);
    let lit = el().absolute(0.0, 0.0).w(w).h_full().looping(spec(-START, -END)).child(lit.absolute(0.0, 0.0));
    let sheen = el()
        .key(format!("{key}-sheen"))
        .absolute(0.0, 0.0)
        .w(band)
        .h_full()
        .clip_fade(band / 2.0, 0.0, band / 2.0, 0.0)
        .looping(spec(START * w / band, END * w / band))
        .a11y_hidden()
        .child(lit);
    row().key(format!("{key}-shimmer")).child(base).child(sheen)
}
