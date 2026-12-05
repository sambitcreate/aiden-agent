//! Ports renderer/components/aiden-activity-mark.tsx
//!
//! Aiden's activity marks (`docs/activity-marks.md`): small vector marks in a 24-unit view box,
//! at most 11 shapes, animating only translation, rotation, scale and opacity. Each track is
//! evaluated as the native ports do: `u = ((t − d) mod D) / D`, eased per segment. Inactive marks
//! and marks under Reduce Motion rest on their `t = 0` pose. Decorative: hidden from assistive
//! technology.

use rune::{Color, El, el};

/// The eleven marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActivityMark {
    TriStep,
    QuadShuffle,
    Compose,
    ScanGrid,
    Glance,
    Bounce,
    HelixCalm,
    HelixTwist,
    HelixSwell,
    HelixDuplex,
    HelixFlat,
}

impl ActivityMark {
    /// `ACTIVITY_MARKS`, in order.
    pub const ALL: [ActivityMark; 11] = [
        ActivityMark::TriStep,
        ActivityMark::QuadShuffle,
        ActivityMark::Compose,
        ActivityMark::ScanGrid,
        ActivityMark::Glance,
        ActivityMark::Bounce,
        ActivityMark::HelixCalm,
        ActivityMark::HelixTwist,
        ActivityMark::HelixSwell,
        ActivityMark::HelixDuplex,
        ActivityMark::HelixFlat,
    ];

    /// `data-aiden-mark`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ActivityMark::TriStep => "tri-step",
            ActivityMark::QuadShuffle => "quad-shuffle",
            ActivityMark::Compose => "compose",
            ActivityMark::ScanGrid => "scan-grid",
            ActivityMark::Glance => "glance",
            ActivityMark::Bounce => "bounce",
            ActivityMark::HelixCalm => "helix-calm",
            ActivityMark::HelixTwist => "helix-twist",
            ActivityMark::HelixSwell => "helix-swell",
            ActivityMark::HelixDuplex => "helix-duplex",
            ActivityMark::HelixFlat => "helix-flat",
        }
    }

    /// The mark with a wire name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == name)
    }

    fn helix(self) -> Option<Helix> {
        let h = |amp, duration, step, zf, zb, ob| Some(Helix { amp, duration, step, zf, zb, ob });
        match self {
            ActivityMark::HelixCalm => h(3.4, 3.6, 0.3, 1.12, 0.78, 0.5),
            ActivityMark::HelixTwist => h(5.0, 1.5, 0.375, 1.3, 0.55, 0.3),
            ActivityMark::HelixSwell => h(3.0, 1.6, 0.2, 1.3, 0.6, 0.35),
            ActivityMark::HelixDuplex => h(5.0, 2.0, 0.2, 1.3, 0.6, 0.35),
            ActivityMark::HelixFlat => h(0.0, 1.0, 0.0, 1.0, 1.0, 1.0),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Helix {
    amp: f64,
    duration: f64,
    step: f64,
    zf: f64,
    zb: f64,
    ob: f64,
}

/// Easings (CSS cubic-bezier control points, `docs/activity-marks.md`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ease(pub f64, pub f64, pub f64, pub f64);

pub const TURN: Ease = Ease(0.5, -0.45, 0.25, 1.45);
pub const SHUFFLE: Ease = Ease(0.65, 0.0, 0.35, 1.0);
pub const COMPOSE: Ease = Ease(0.4, 0.0, 0.2, 1.0);
pub const IN_OUT: Ease = Ease(0.42, 0.0, 0.58, 1.0);
pub const LOOK: Ease = Ease(0.5, 0.0, 0.3, 1.0);
pub const BOUNCE: Ease = Ease(0.45, 0.0, 0.55, 1.0);

impl Ease {
    /// `cubic-bezier(x1, y1, x2, y2)` at progress `x`.
    pub fn at(self, x: f64) -> f64 {
        let Ease(x1, y1, x2, y2) = self;
        let bez = |a: f64, b: f64, t: f64| 3.0 * a * t * (1.0 - t).powi(2) + 3.0 * b * t * t * (1.0 - t) + t.powi(3);
        let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
        let mut t = x;
        for _ in 0..48 {
            let v = bez(x1, x2, t);
            if (v - x).abs() < 1e-9 {
                break;
            }
            if v < x {
                lo = t
            } else {
                hi = t
            }
            t = (lo + hi) / 2.0;
        }
        bez(y1, y2, t)
    }
}

/// One animated property: duration and delay in seconds, keyframes `(offset, value)`.
#[derive(Clone, Copy, Debug)]
pub struct Track {
    pub duration: f64,
    pub delay: f64,
    pub keys: &'static [(f64, f64)],
    pub ease: Ease,
    /// Multiplies every value (helix amplitudes, swell's second wave).
    pub gain: f64,
}

impl Track {
    /// The value at clock time `t` seconds.
    pub fn at(&self, t: f64) -> f64 {
        let d = self.duration;
        let u = ((t - self.delay) % d + d) % d / d;
        let keys = self.keys;
        let mut i = 0;
        while i + 1 < keys.len() && keys[i + 1].0 < u {
            i += 1;
        }
        let (a, b) = (keys[i], keys[(i + 1).min(keys.len() - 1)]);
        let span = b.0 - a.0;
        let p = if span <= 0.0 { 0.0 } else { ((u - a.0) / span).clamp(0.0, 1.0) };
        (a.1 + (b.1 - a.1) * self.ease.at(p)) * self.gain
    }
}

/// `phase(seconds, period)`: an offset wrapped into `(-period, 0]`, so a track starts mid-cycle
/// at once like `(t − d) mod D` instead of waiting on a positive delay.
pub fn phase(seconds: f64, period: f64) -> f64 {
    let wrapped = -((((-seconds) % period) + period) % period);
    // `Number(wrapped.toFixed(3)) || 0`: three decimals, and `-0` prints as `0`.
    let fixed = (wrapped * 1000.0).round() / 1000.0;
    if fixed == 0.0 { 0.0 } else { fixed }
}

/// A shape's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Circle,
    Rect,
}

/// One shape's pose at a time, in view-box units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapePose {
    pub kind: ShapeKind,
    /// Centre.
    pub cx: f64,
    pub cy: f64,
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    pub opacity: f64,
}

const TRIANGLE: [(f64, f64); 3] = [(12.0, 5.5), (17.63, 15.25), (6.37, 15.25)];
const SHUFFLE_HOMES: [(f64, f64); 4] = [(7.0, 7.0), (17.0, 7.0), (7.0, 17.0), (17.0, 17.0)];
const SHUFFLE_A: [(f64, f64); 4] = [(-2.2, -2.2), (-7.4, 2.6), (7.4, -2.6), (2.2, 2.2)];
const SHUFFLE_B: [(f64, f64); 4] = [(10.0, 0.0), (0.0, 10.0), (0.0, -10.0), (-10.0, 0.0)];
const COMPOSE_LINES: [(f64, f64); 3] = [(5.5, 16.0), (10.7, 12.0), (15.9, 14.0)];
const GRID: [f64; 3] = [6.0, 12.0, 18.0];
const HELIX_COLUMNS: [f64; 5] = [4.0, 8.0, 12.0, 16.0, 20.0];

const UNIT: &[(f64, f64)] = &[(0.0, 0.0), (0.18, 1.0), (0.36, 0.0), (0.56, 0.0), (0.72, 0.0), (0.9, 0.0), (1.0, 0.0)];
const CORNER: &[(f64, f64)] = &[(0.0, 0.0), (0.18, 0.0), (0.36, 0.0), (0.56, 1.0), (0.72, 1.0), (0.9, 0.0), (1.0, 0.0)];
const TURN_KEYS: &[(f64, f64)] =
    &[(0.0, 0.0), (0.22, 120.0), (0.3333, 120.0), (0.5533, 240.0), (0.6666, 240.0), (0.8866, 360.0), (1.0, 360.0)];
const COMPOSE_SCALE: &[(f64, f64)] = &[(0.0, 0.16), (0.35, 1.0), (0.7, 1.0), (1.0, 0.16)];
const COMPOSE_OPACITY: &[(f64, f64)] = &[(0.0, 0.35), (0.35, 1.0), (0.7, 1.0), (1.0, 0.35)];
const SCAN_SCALE: &[(f64, f64)] = &[(0.0, 1.0), (0.3, 1.18), (0.7, 1.0), (1.0, 1.0)];
const SCAN_OPACITY: &[(f64, f64)] = &[(0.0, 0.2), (0.3, 1.0), (0.7, 0.2), (1.0, 0.2)];
const LOOK_KEYS: &[(f64, f64)] =
    &[(0.0, 0.0), (0.14, 0.0), (0.24, -2.6), (0.4, -2.6), (0.52, 2.6), (0.68, 2.6), (0.8, 0.0), (1.0, 0.0)];
const BLINK_KEYS: &[(f64, f64)] = &[(0.0, 1.0), (0.86, 1.0), (0.9, 0.1), (0.94, 1.0), (1.0, 1.0)];
const BOUNCE_KEYS: &[(f64, f64)] = &[(0.0, 0.0), (0.27, -5.0), (0.55, 0.0), (1.0, 0.0)];
const WAVE: &[(f64, f64)] = &[(0.0, -1.0), (0.5, 1.0), (1.0, -1.0)];
const DEPTH: &[(f64, f64)] = &[(0.0, 0.0), (0.5, 1.0), (1.0, 0.0)];

fn track(duration: f64, delay: f64, keys: &'static [(f64, f64)], ease: Ease) -> Track {
    Track { duration, delay, keys, ease, gain: 1.0 }
}

fn circle(cx: f64, cy: f64, r: f64, opacity: f64) -> ShapePose {
    ShapePose { kind: ShapeKind::Circle, cx, cy, width: 2.0 * r, height: 2.0 * r, radius: r, opacity }
}

/// `levelStep`: an explicit 0–1 voice level picks one of five swell steps; NaN picks none.
pub fn level_step(level: Option<f64>) -> Option<u8> {
    let level = level.filter(|l| l.is_finite())?;
    // `Math.round` (half up) of a value in [0, 4].
    Some((level.clamp(0.0, 1.0) * 4.0 + 0.5).floor() as u8)
}

/// Every shape's pose at clock time `t` seconds (`0.0` for the still pose). `level` is the
/// swell step from [`level_step`].
pub fn pose(mark: ActivityMark, t: f64, level: Option<u8>) -> Vec<ShapePose> {
    match mark {
        ActivityMark::TriStep => {
            let deg = track(2.7, 0.0, TURN_KEYS, TURN).at(t).to_radians();
            let (s, c) = deg.sin_cos();
            TRIANGLE
                .iter()
                .map(|&(x, y)| {
                    let (dx, dy) = (x - 12.0, y - 12.0);
                    circle(12.0 + dx * c - dy * s, 12.0 + dx * s + dy * c, 2.6, 1.0)
                })
                .collect()
        }
        ActivityMark::QuadShuffle => (0..4)
            .map(|i| {
                let a = track(2.6, 0.0, UNIT, SHUFFLE).at(t);
                let b = track(2.6, 0.0, CORNER, SHUFFLE).at(t);
                let (hx, hy) = SHUFFLE_HOMES[i];
                circle(
                    hx + a * SHUFFLE_A[i].0 + b * SHUFFLE_B[i].0,
                    hy + a * SHUFFLE_A[i].1 + b * SHUFFLE_B[i].1,
                    2.4,
                    1.0,
                )
            })
            .collect(),
        ActivityMark::Compose => COMPOSE_LINES
            .iter()
            .enumerate()
            .map(|(i, &(y, width))| {
                let d = i as f64 * 0.16 - 1.1;
                let sx = track(2.2, d, COMPOSE_SCALE, COMPOSE).at(t);
                let w = width * sx;
                ShapePose {
                    kind: ShapeKind::Rect,
                    cx: 4.0 + w / 2.0,
                    cy: y + 1.3,
                    width: w,
                    height: 2.6,
                    radius: 1.3,
                    opacity: track(2.2, d, COMPOSE_OPACITY, COMPOSE).at(t),
                }
            })
            .collect(),
        ActivityMark::ScanGrid => GRID
            .iter()
            .flat_map(|&cy| {
                GRID.iter().enumerate().map(move |(col, &cx)| {
                    let d = col as f64 * 0.18 - 0.45;
                    let s = track(1.5, d, SCAN_SCALE, IN_OUT).at(t);
                    circle(cx, cy, 1.9 * s, track(1.5, d, SCAN_OPACITY, IN_OUT).at(t))
                })
            })
            .collect(),
        ActivityMark::Glance => {
            let dx = track(4.0, 0.0, LOOK_KEYS, LOOK).at(t);
            let sy = track(4.0, 0.0, BLINK_KEYS, IN_OUT).at(t);
            [7.0, 13.6]
                .iter()
                .map(|&x| ShapePose {
                    kind: ShapeKind::Rect,
                    cx: x + 1.7 + dx,
                    cy: 12.0,
                    width: 3.4,
                    height: 7.0 * sy,
                    radius: 1.7 * sy.min(1.0),
                    opacity: 1.0,
                })
                .collect()
        }
        ActivityMark::Bounce => [5.5, 12.0, 18.5]
            .iter()
            .enumerate()
            .map(|(i, &cx)| circle(cx, 13.0 + track(1.2, i as f64 * 0.13, BOUNCE_KEYS, BOUNCE).at(t), 2.4, 1.0))
            .collect(),
        helix => {
            let Some(h) = helix.helix() else { return Vec::new() };
            let flat = helix == ActivityMark::HelixFlat;
            let mut out = Vec::with_capacity(10);
            for strand_b in [true, false] {
                let ph = if strand_b { 0.5 } else { 0.0 };
                for (i, &x) in HELIX_COLUMNS.iter().enumerate() {
                    let d = -(i as f64 * h.step) - ph * h.duration;
                    let (dy, depth) = if flat {
                        (0.0, 0.0)
                    } else {
                        (
                            Track { gain: h.amp, ..track(h.duration, d, WAVE, IN_OUT) }.at(t),
                            track(h.duration, d + h.duration / 4.0, DEPTH, IN_OUT).at(t),
                        )
                    };
                    let wave = if helix == ActivityMark::HelixSwell {
                        let amp2 = level.map_or(3.0, |step| 1.0 + f64::from(step));
                        Track { gain: amp2, ..track(2.3, i as f64 * -0.45, WAVE, IN_OUT) }.at(t)
                    } else {
                        0.0
                    };
                    let scale = h.zf + (h.zb - h.zf) * depth;
                    let mut opacity = 1.0 + (h.ob - 1.0) * depth;
                    if helix == ActivityMark::HelixDuplex && strand_b {
                        opacity *= 0.55;
                    }
                    if flat {
                        opacity = 0.45;
                    }
                    out.push(circle(x, 12.0 + dy + wave, 1.8 * scale, opacity));
                }
            }
            out
        }
    }
}

/// The phase offsets each mark's tracks start at, in seconds (the inline `animation-delay`s).
pub fn delays(mark: ActivityMark) -> Vec<f64> {
    match mark {
        ActivityMark::TriStep | ActivityMark::QuadShuffle | ActivityMark::Glance => Vec::new(),
        ActivityMark::Compose => (0..3).map(|i| phase(i as f64 * 0.16 - 1.1, 2.2)).collect(),
        ActivityMark::ScanGrid => (0..9).map(|k| phase((k % 3) as f64 * 0.18 - 0.45, 1.5)).collect(),
        ActivityMark::Bounce => (0..3).map(|i| phase(i as f64 * 0.13, 1.2)).collect(),
        helix => {
            let Some(h) = helix.helix() else { return Vec::new() };
            let mut out = Vec::new();
            for strand_b in [true, false] {
                for i in 0..5 {
                    let position = -(i as f64 * h.step) - (if strand_b { 0.5 } else { 0.0 }) * h.duration;
                    out.push(phase(position, h.duration));
                    out.push(phase(position + h.duration / 4.0, h.duration));
                    if helix == ActivityMark::HelixSwell {
                        out.push(phase(i as f64 * -0.45, 2.3));
                    }
                }
            }
            out
        }
    }
}

/// `<AidenActivityMark>` props.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkProps {
    pub mark: ActivityMark,
    /// Rendered size in points (20 inline, 16 compact, 64 Live).
    pub size: f32,
    /// False freezes the mark on its still pose.
    pub active: bool,
    pub level: Option<f64>,
}

impl MarkProps {
    /// A 20-point active mark.
    pub fn new(mark: ActivityMark) -> Self {
        Self { mark, size: 20.0, active: true, level: None }
    }

    /// `data-paused`.
    pub fn paused(&self) -> bool {
        !self.active
    }
}

/// The mark at clock time `t` (frozen at 0 when inactive or under `reduced`), drawn in `ink`.
pub fn view(props: MarkProps, ink: Color, reduced: bool, t: f64) -> El {
    let t = if props.paused() || reduced { 0.0 } else { t };
    let k = props.size / 24.0;
    let mut root = el().key(format!("aiden-mark-{}", props.mark.as_str())).size(props.size, props.size).a11y_hidden();
    for shape in pose(props.mark, t, level_step(props.level)) {
        let w = (shape.width as f32) * k;
        let h = (shape.height as f32) * k;
        let x = (shape.cx as f32) * k - w / 2.0;
        let y = (shape.cy as f32) * k - h / 2.0;
        root = root.child(
            el().absolute(x, y)
                .size(w, h)
                .radius((shape.radius as f32) * k)
                .fill(ink.alpha(ink.a * shape.opacity as f32)),
        );
    }
    root
}

/// One delay as `animation-delay` prints it (`-1.07s`, `0s`).
pub fn css_seconds(seconds: f64) -> String {
    format!("{seconds}s")
}
