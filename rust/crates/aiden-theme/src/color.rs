//! Ports renderer/shared/appearance.ts (colour math: `hexToRgb` … `foregroundForFill`,
//! `colorContrastRatio`).
//!
//! sRGB 8-bit arithmetic in `f64` with JavaScript rounding (`Math.round`, `toFixed`), so every
//! emitted string matches the TS resolver byte for byte.

use aiden_json::{js_round, js_to_fixed};

/// `/^#[0-9a-f]{6}$/i`.
pub fn is_hex_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn clamp(value: f64, minimum: f64, maximum: f64) -> f64 {
    // `Math.min(maximum, Math.max(minimum, value))`, NaN propagating as in JS.
    if value.is_nan() {
        return f64::NAN;
    }
    maximum.min(minimum.max(value))
}

/// `Number.parseInt(hex.slice(a, b), 16)`: NaN when the pair is not hex.
fn channel(hex: &str, at: usize) -> f64 {
    hex.get(at..at + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()).map_or(f64::NAN, f64::from)
}

/// `hexToRgb`.
pub fn hex_to_rgb(hex: &str) -> [f64; 3] {
    [channel(hex, 1), channel(hex, 3), channel(hex, 5)]
}

fn channel_hex(value: f64) -> String {
    let v = clamp(js_round(value), 0.0, 255.0);
    if v.is_nan() {
        return "NaN".to_owned();
    }
    // `v` is an integer in 0..=255 here.
    format!("{:02x}", v as u8)
}

/// `rgbToHex`: upper-case `#RRGGBB`.
pub fn rgb_to_hex(rgb: [f64; 3]) -> String {
    format!("#{}{}{}", channel_hex(rgb[0]), channel_hex(rgb[1]), channel_hex(rgb[2])).to_uppercase()
}

/// `mixHex(from, to, amount)`: 8-bit sRGB interpolation, rounded with `Math.round`.
pub fn mix_hex(from: &str, to: &str, amount: f64) -> String {
    let a = hex_to_rgb(from);
    let b = hex_to_rgb(to);
    let weight = clamp(amount, 0.0, 1.0);
    rgb_to_hex([a[0] + (b[0] - a[0]) * weight, a[1] + (b[1] - a[1]) * weight, a[2] + (b[2] - a[2]) * weight])
}

/// `alphaHex(hex, alpha)`: `rgb(R G B / A.AAA)`.
pub fn alpha_hex(hex: &str, alpha: f64) -> String {
    let [r, g, b] = hex_to_rgb(hex);
    let n = |v: f64| if v.is_nan() { "NaN".to_owned() } else { format!("{}", v as u8) };
    format!("rgb({} {} {} / {})", n(r), n(g), n(b), js_to_fixed(clamp(alpha, 0.0, 1.0), 3))
}

fn relative_luminance_channel(channel: f64) -> f64 {
    let value = channel / 255.0;
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

/// `colorContrastRatio`: WCAG ratio, 0 when either side is not `#RRGGBB`.
pub fn contrast_ratio(first: &str, second: &str) -> f64 {
    if !is_hex_color(first) || !is_hex_color(second) {
        return 0.0;
    }
    let luminance = |hex: &str| {
        let [r, g, b] = hex_to_rgb(hex);
        0.2126 * relative_luminance_channel(r)
            + 0.7152 * relative_luminance_channel(g)
            + 0.0722 * relative_luminance_channel(b)
    };
    let a = luminance(first);
    let b = luminance(second);
    let lightest = a.max(b);
    let darkest = a.min(b);
    (lightest + 0.05) / (darkest + 0.05)
}

fn minimum_contrast_ratio(color: &str, surfaces: &[String]) -> f64 {
    // `Math.min(...surfaces.map(...))`.
    surfaces.iter().map(|surface| contrast_ratio(color, surface)).fold(f64::INFINITY, f64::min)
}

/// `Array.prototype.sort` (stable) by descending minimum ratio, then `[0]`.
fn best_of(candidates: Vec<String>, surfaces: &[String]) -> Option<String> {
    let mut scored: Vec<(f64, String)> =
        candidates.into_iter().map(|c| (minimum_contrast_ratio(&c, surfaces), c)).collect();
    scored.sort_by(|left, right| right.0.partial_cmp(&left.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().next().map(|(_, c)| c)
}

/// `contrastCorrectColor`: keep the hue, moving toward black or white only as far as needed to
/// reach `minimum` on every surface, then the fallbacks, then black or white.
pub fn contrast_correct(preferred: &str, surfaces: &[String], minimum: f64, fallbacks: &[&str]) -> String {
    let normalized = mix_hex(preferred, preferred, 0.0);
    if minimum_contrast_ratio(&normalized, surfaces) >= minimum {
        return normalized;
    }
    let steps = 256;
    for index in 1..=steps {
        let amount = f64::from(index) / f64::from(steps);
        let candidates: Vec<String> =
            [mix_hex(&normalized, "#000000", amount), mix_hex(&normalized, "#FFFFFF", amount)]
                .into_iter()
                .filter(|candidate| minimum_contrast_ratio(candidate, surfaces) >= minimum)
                .collect();
        if let Some(best) = best_of(candidates, surfaces) {
            return best;
        }
    }
    let mut fallback_candidates: Vec<String> = fallbacks.iter().map(|c| mix_hex(c, c, 0.0)).collect();
    fallback_candidates.push("#000000".to_owned());
    fallback_candidates.push("#FFFFFF".to_owned());
    if let Some(readable) =
        fallback_candidates.iter().find(|candidate| minimum_contrast_ratio(candidate, surfaces) >= minimum)
    {
        return readable.clone();
    }
    best_of(fallback_candidates, surfaces).unwrap_or_else(|| "#000000".to_owned())
}

/// `foregroundForFill`.
pub fn foreground_for_fill(fill: &str, light: bool) -> &'static str {
    let preferred = if light { "#FFFFFF" } else { "#000000" };
    let alternate = if preferred == "#FFFFFF" { "#000000" } else { "#FFFFFF" };
    if contrast_ratio(fill, preferred) >= 4.5 { preferred } else { alternate }
}

/// `SolidFill`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SolidFill {
    pub fill: String,
    pub foreground: String,
    pub hover: String,
    pub active: String,
}

/// `MAX_FILL_DEEPENING`.
const MAX_FILL_DEEPENING: f64 = 0.45;

/// `solidFill`: deepen toward black until white reaches 4.5:1 (at most 45 %), with hover and
/// active states that move away from the content colour (reversing at pure extremes).
pub fn solid_fill(base: &str, light: bool) -> SolidFill {
    let color = mix_hex(base, base, 0.0);
    let mut fill = color.clone();
    let mut foreground =
        if contrast_ratio(&color, "#FFFFFF") >= contrast_ratio(&color, "#000000") { "#FFFFFF" } else { "#000000" };
    let mut step = 0.0_f64;
    while step <= MAX_FILL_DEEPENING * 100.0 {
        let candidate = mix_hex(&color, "#000000", step / 100.0);
        if contrast_ratio(&candidate, "#FFFFFF") >= 4.5 {
            fill = candidate;
            foreground = "#FFFFFF";
            break;
        }
        step += 1.0;
    }
    let away = if foreground == "#FFFFFF" { "#000000" } else { "#FFFFFF" };
    let toward = if mix_hex(&fill, away, 0.01) == fill { foreground } else { away };
    let amounts = if foreground == "#FFFFFF" && !light {
        [0.1, 0.18]
    } else if light {
        [0.07, 0.14]
    } else {
        [0.14, 0.22]
    };
    SolidFill {
        hover: mix_hex(&fill, toward, amounts[0]),
        active: mix_hex(&fill, toward, amounts[1]),
        fill,
        foreground: foreground.to_owned(),
    }
}
