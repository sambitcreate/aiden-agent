//! The floating Aiden Live ribbon (`renderer/components/assistant/live-ribbon.tsx`,
//! `live-ribbon-wave.tsx`, `use-live-ribbon-placement.ts`, `live-app-control-layer.tsx`).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_icons::lucide;
use aiden_live::aiden_live_settings::{AIDEN_LIVE_SPEEDS, AIDEN_LIVE_VOICES, AidenLiveRibbonColors};
use aiden_live::assistant_live_controller::{AssistantLiveCaption, LiveCaptionDirection};
use aiden_live::live_activity::LiveActivity;
use aiden_theme::generated::RADII;
use aiden_theme::tokens::Elevations;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::components::text::glyph;
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::{Motion, Pal, Type};
use rune::{
    Align, Color, El, HasPopup, Key, LineCap, LiveRegion, LoopSpec, Shadow, Shape, Side, Span, Tx, canvas, col, el,
    icon, rich, row, text,
};

use crate::live_dock::LiveStopArm;
use crate::live_guard::{LiveGuard, attach_guard, live_guard_region, mark_confirm_answer};
use crate::live_preferences::LivePreferencesPatch;

/// The Spectrum ribbon colours (`--live-spectrum-1..5` in renderer/styles.css).
pub const LIVE_RIBBON_SPECTRUM_HEX: [&str; 5] = ["#FF5A5F", "#FFB020", "#FFF6D6", "#3E97F6", "#8B5CF6"];
/// The pill's fixed dark-glass ink (`--live-glass-ink`).
pub const LIVE_GLASS_INK_HEX: &str = "#F2F4F7";
/// The pill's fixed dark-glass secondary ink (`--live-glass-ink-secondary`).
pub const LIVE_GLASS_INK_SECONDARY_HEX: &str = "#B0B7C0";
/// The pill's fixed dark-glass fill (`--live-glass-fill`).
pub const LIVE_GLASS_FILL_HEX: &str = "#0C0D11";
/// The ribbon column width.
pub const LIVE_RIBBON_WIDTH: f32 = 380.0;
/// The captions card is wider than the pill and overflows it equally on both sides.
pub const LIVE_RIBBON_CAPTIONS_WIDTH: f32 = LIVE_RIBBON_WIDTH + 60.0;
/// Gap above the composer's card.
pub const GAP_ABOVE_COMPOSER: f64 = 12.0;
/// Window edge margin for the ribbon and corner pill.
pub const EDGE_MARGIN: f64 = 8.0;
/// The ribbon's End key, focused by the Live shortcut.
pub const LIVE_RIBBON_END_KEY: &str = "live-ribbon-end";
/// The ribbon's menu trigger key.
pub const LIVE_RIBBON_MENU_TRIGGER_KEY: &str = "live-ribbon-menu-trigger";
/// The ribbon root key.
pub const LIVE_RIBBON_KEY: &str = "live-ribbon";
/// The ribbon menu's portal root key.
pub const LIVE_RIBBON_MENU_KEY: &str = "live-ribbon-menu";
/// The voice submenu's root key.
pub const LIVE_RIBBON_VOICE_MENU_KEY: &str = "live-ribbon-voice-menu";
/// The tallest the voice list grows before it scrolls (`24rem`).
const LIVE_RIBBON_VOICE_MENU_MAX_H: f32 = 384.0;

fn hex(value: &str) -> Color {
    rune_core::color::hex(value).unwrap_or(rune::Color::TRANSPARENT)
}

/// The pill's fixed dark-glass palette: the pill stays dark glass in light themes too.
pub fn glass_palette(p: &Pal) -> Pal {
    let ink = hex(LIVE_GLASS_INK_HEX);
    let ink2 = hex(LIVE_GLASS_INK_SECONDARY_HEX);
    let control = hex("#D1D4DA").alpha(0.10);
    let hover = hex("#D1D4DA").alpha(0.16);
    let active = hex("#D1D4DA").alpha(0.22);
    let mut glass = *p;
    glass.text = ink;
    glass.toolbar_icon = ink;
    glass.text2 = ink2;
    glass.text3 = ink2;
    glass.control = control;
    glass.control_hover = hover;
    glass.control_active = active;
    glass.list_hover = control;
    glass.list_selection = hover;
    glass.focus_ring = ink;
    // `--elevation-control: none`: controls sit flat on the glass.
    glass.elevation = &GLASS_ELEVATIONS;
    glass
}

static GLASS_ELEVATIONS: Elevations = Elevations {
    control: &[],
    control_hover: &[],
    control_pressed: &[],
    popover: &[],
    toast: &[],
    dialog: &[],
    modal: &[],
    onboarding: &[],
    composer: &[],
};

/// `--live-glass-elevation`.
fn glass_shadows(dark: bool) -> [Shadow; 2] {
    let shadow = |y, blur, spread, color| Shadow { x: 0.0, y, blur, spread, color, inset: false };
    if dark {
        [shadow(18.0, 52.0, 0.0, hex("#000000").alpha(0.5)), shadow(0.0, 0.0, 0.5, hex("#FFFFFF").alpha(0.1))]
    } else {
        let ink = hex("#101828");
        [shadow(18.0, 44.0, 0.0, ink.alpha(0.28)), shadow(1.0, 2.0, 0.0, ink.alpha(0.2))]
    }
}

/// `AidenLiveMarkState`: what the Live mark shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveRibbonMark {
    /// Live is ready (idle mark).
    #[default]
    Ready,
    /// Connecting.
    Connecting,
    /// Listening to the user.
    Listening,
    /// Thinking.
    Thinking,
    /// Speaking.
    Speaking,
    /// Acting in Aiden.
    Acting,
    /// Disconnected.
    Error,
    /// Unavailable.
    Unavailable,
}

/// What the pill shows: a request that needs you wins over what Live is doing
/// (`liveRibbonState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveRibbonStateKind {
    /// Listening to the user.
    Listening,
    /// Thinking or connecting.
    Thinking,
    /// Speaking.
    Speaking,
    /// Acting in Aiden.
    Acting,
    /// An approval waits.
    Approval,
    /// A confirmation waits.
    Confirm,
}

/// Computes the ribbon state from the mark and activity (`liveRibbonState`).
#[must_use]
pub fn live_ribbon_state(mark: LiveRibbonMark, activity: Option<&LiveActivity>) -> LiveRibbonStateKind {
    match activity {
        Some(LiveActivity::Approval { .. }) => return LiveRibbonStateKind::Approval,
        Some(LiveActivity::Confirm { .. }) => return LiveRibbonStateKind::Confirm,
        Some(LiveActivity::Acting { .. }) => return LiveRibbonStateKind::Acting,
        None => {}
    }
    match mark {
        LiveRibbonMark::Acting => LiveRibbonStateKind::Acting,
        LiveRibbonMark::Speaking => LiveRibbonStateKind::Speaking,
        LiveRibbonMark::Thinking | LiveRibbonMark::Connecting => LiveRibbonStateKind::Thinking,
        _ => LiveRibbonStateKind::Listening,
    }
}

/// `liveRibbonAmplitude`: how tall the ribbon stands for a state and 0–1 level.
#[must_use]
pub fn live_ribbon_amplitude(motion: LiveRibbonMotion, level: f64) -> f64 {
    let bounded = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    match motion {
        LiveRibbonMotion::Listening => 0.35 + bounded * 0.65,
        LiveRibbonMotion::Speaking => 0.45 + bounded * 0.55,
        LiveRibbonMotion::Thinking => 0.28,
        LiveRibbonMotion::Waiting => 0.22,
    }
}

/// The ribbon wave's motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveRibbonMotion {
    /// Listening.
    Listening,
    /// Thinking.
    Thinking,
    /// Speaking.
    Speaking,
    /// Acting / waiting for an answer.
    Waiting,
}

impl LiveRibbonMotion {
    /// The motion for a ribbon state (`MOTION`).
    pub const fn from_state(state: LiveRibbonStateKind) -> Self {
        match state {
            LiveRibbonStateKind::Listening => Self::Listening,
            LiveRibbonStateKind::Thinking => Self::Thinking,
            LiveRibbonStateKind::Speaking => Self::Speaking,
            LiveRibbonStateKind::Acting | LiveRibbonStateKind::Approval | LiveRibbonStateKind::Confirm => Self::Waiting,
        }
    }

    /// `data-motion`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Listening => "listening",
            Self::Thinking => "thinking",
            Self::Speaking => "speaking",
            Self::Waiting => "waiting",
        }
    }
}

/// The palette for a ribbon colour choice (`ribbonPalette`).
#[must_use]
pub fn ribbon_palette(colors: AidenLiveRibbonColors, accent: Color, ink: Color) -> [Color; 5] {
    match colors {
        AidenLiveRibbonColors::Spectrum => {
            let c = |i: usize| hex(LIVE_RIBBON_SPECTRUM_HEX[i]);
            [c(0), c(1), c(2), c(3), c(4)]
        }
        AidenLiveRibbonColors::Accent => [accent, accent, ink, accent, accent],
    }
}

/// One wave strand (`Strands` in `live-ribbon-wave.tsx`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonStrand {
    /// Index into the palette, or -1 for the gradient core.
    pub color: i32,
    /// Stroke width.
    pub width: f32,
    /// Softness bucket.
    pub blur: f32,
    /// Base alpha.
    pub alpha: f32,
    /// Hump height as a share of the half-height.
    pub lift: f32,
    /// Ripple cycles across the width.
    pub cycles: f32,
    /// Ripple travel speed.
    pub speed: f32,
    /// Starting phase.
    pub phase: f32,
}

/// The five ribbon strands.
pub const LIVE_RIBBON_STRANDS: [RibbonStrand; 5] = [
    RibbonStrand { color: 0, width: 9.0, blur: 5.0, alpha: 0.8, lift: 0.62, cycles: 1.1, speed: 0.9, phase: 0.0 },
    RibbonStrand { color: 3, width: 11.0, blur: 5.0, alpha: 0.85, lift: 0.5, cycles: 0.9, speed: -0.7, phase: 1.7 },
    RibbonStrand { color: 1, width: 7.0, blur: 5.0, alpha: 0.7, lift: 0.7, cycles: 1.4, speed: 1.2, phase: 3.1 },
    RibbonStrand { color: -1, width: 3.0, blur: 1.0, alpha: 1.0, lift: 0.6, cycles: 1.0, speed: 0.8, phase: 0.6 },
    RibbonStrand { color: 2, width: 2.0, blur: 0.0, alpha: 0.9, lift: 0.55, cycles: 1.2, speed: -1.0, phase: 2.4 },
];

/// One concentric soft pass used instead of a blur filter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonStrokePass {
    /// Extra stroke width.
    pub width_delta: f32,
    /// Alpha scale.
    pub alpha_scale: f32,
}

const SOFT_GLOW_PASSES: [RibbonStrokePass; 3] = [
    RibbonStrokePass { width_delta: 11.0, alpha_scale: 0.14 },
    RibbonStrokePass { width_delta: 5.5, alpha_scale: 0.26 },
    RibbonStrokePass { width_delta: 0.0, alpha_scale: 0.42 },
];
const SOFT_CORE_PASSES: [RibbonStrokePass; 2] =
    [RibbonStrokePass { width_delta: 2.0, alpha_scale: 0.3 }, RibbonStrokePass { width_delta: 0.0, alpha_scale: 0.85 }];
const CRISP_PASSES: [RibbonStrokePass; 1] = [RibbonStrokePass { width_delta: 0.0, alpha_scale: 1.0 }];

/// Layered soft strokes for a strand (`passesForBlur`): no blur filters are used.
#[must_use]
pub fn ribbon_stroke_passes(blur: f32) -> &'static [RibbonStrokePass] {
    if blur >= 4.0 {
        &SOFT_GLOW_PASSES
    } else if blur > 0.0 {
        &SOFT_CORE_PASSES
    } else {
        &CRISP_PASSES
    }
}

/// A strand's y at x (`strandY`).
#[must_use]
pub fn ribbon_strand_y(strand: &RibbonStrand, x: f64, width: f64, mid: f64, amplitude: f64, time: f64) -> f64 {
    let u = x / width;
    let envelope = (std::f64::consts::PI * u).sin().powi(2);
    let ripple = (std::f64::consts::TAU * f64::from(strand.cycles) * u
        + f64::from(strand.phase)
        + time * f64::from(strand.speed))
    .sin();
    mid - envelope * mid * f64::from(strand.lift) * amplitude * (0.55 + 0.45 * ripple)
}

/// Data attached to the wave element (`data-motion`, `data-colors`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveRibbonWaveInfo {
    /// Motion.
    pub motion: LiveRibbonMotion,
    /// Colour choice.
    pub colors: AidenLiveRibbonColors,
}

/// What the wave is asked to show (`LiveRibbonWave`'s props and the appearance it reads).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRibbonWaveProps {
    /// Motion.
    pub motion: LiveRibbonMotion,
    /// Colour choice.
    pub colors: AidenLiveRibbonColors,
    /// Width in points.
    pub width: f32,
    /// Height in points.
    pub height: f32,
    /// `--accent`.
    pub accent: Color,
    /// `--live-glass-ink`.
    pub ink: Color,
}

/// The wave: what it draws now and whether it wants another frame. The ribbon keeps one for as
/// long as it is mounted ([`LiveRibbonState::wave`]), feeds it on every view, and the host's poll
/// steps it through [`LiveRibbonState::animate_wave`].
#[derive(Clone, Debug)]
pub struct LiveRibbonWaveState {
    props: LiveRibbonWaveProps,
    palette: [Color; 5],
    visible: bool,
    app_reduce_motion: Option<bool>,
    system_reduce_motion: bool,
    scheduled: bool,
    level: f64,
    smoothed: f64,
    time_s: f64,
    /// The clock of the last frame, in seconds.
    stepped_at: Option<f64>,
    amplitude: f64,
    phase_time: f64,
}

impl LiveRibbonWaveState {
    /// Mounts the wave: asks for its first frame, or holds one still pose under Reduce Motion.
    /// `app_reduce_motion` is Aiden's own setting; before it is known the system's applies.
    #[must_use]
    pub fn new(props: LiveRibbonWaveProps, app_reduce_motion: Option<bool>, system_reduce_motion: bool) -> Self {
        let mut wave = Self {
            props,
            palette: ribbon_palette(props.colors, props.accent, props.ink),
            visible: true,
            app_reduce_motion,
            system_reduce_motion,
            scheduled: false,
            level: 0.0,
            smoothed: 0.0,
            time_s: 0.0,
            stepped_at: None,
            amplitude: live_ribbon_amplitude(props.motion, 0.0),
            phase_time: 0.0,
        };
        wave.on_motion_preference();
        wave
    }

    /// What the wave shows.
    #[must_use]
    pub fn props(&self) -> LiveRibbonWaveProps {
        self.props
    }

    /// The current palette.
    #[must_use]
    pub fn palette(&self) -> [Color; 5] {
        self.palette
    }

    /// Whether the wave wants another frame.
    #[must_use]
    pub fn wants_frame(&self) -> bool {
        self.scheduled
    }

    /// Whether Reduce Motion is in effect (`prefersReducedMotion`): Aiden's setting once it is
    /// known, else the system's.
    #[must_use]
    pub fn reduce_motion(&self) -> bool {
        self.app_reduce_motion.unwrap_or(self.system_reduce_motion)
    }

    fn resume(&mut self) {
        if !self.scheduled && self.visible {
            self.scheduled = true;
            self.stepped_at = None;
        }
    }

    /// One complete still pose; only the words around it change.
    fn still(&mut self) {
        self.amplitude = live_ribbon_amplitude(self.props.motion, 0.4);
        self.phase_time = 0.0;
    }

    fn on_motion_preference(&mut self) {
        if self.reduce_motion() {
            self.scheduled = false;
            self.still();
        } else {
            self.resume();
        }
    }

    /// Takes new props: another state, colour choice or size starts the motion over, a new accent
    /// only recolours it.
    pub fn set_props(&mut self, props: LiveRibbonWaveProps) {
        if props == self.props {
            return;
        }
        let restart = LiveRibbonWaveProps { accent: props.accent, ink: props.ink, ..self.props } != props;
        self.props = props;
        self.palette = ribbon_palette(props.colors, props.accent, props.ink);
        if restart {
            self.smoothed = 0.0;
            self.time_s = 0.0;
            self.stepped_at = None;
            self.amplitude = live_ribbon_amplitude(props.motion, 0.0);
            self.phase_time = 0.0;
        }
        self.on_motion_preference();
    }

    /// The window was hidden or shown (`visibilitychange`).
    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        if visible { self.on_motion_preference() } else { self.scheduled = false }
    }

    /// Aiden's own Reduce Motion setting and the system's.
    pub fn set_reduce_motion(&mut self, app: Option<bool>, system: bool) {
        if (app, system) != (self.app_reduce_motion, self.system_reduce_motion) {
            self.app_reduce_motion = app;
            self.system_reduce_motion = system;
            self.on_motion_preference();
        }
    }

    /// The audio level, read once per frame.
    pub fn set_level(&mut self, level: f64) {
        self.level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    }

    /// Runs the waiting frame at `now` seconds. Hidden, it stops; under Reduce Motion it holds the
    /// still pose; otherwise it follows the level and asks for the next frame. Returns whether the
    /// picture changed.
    pub fn frame(&mut self, now: f64) -> bool {
        if !std::mem::take(&mut self.scheduled) || !self.visible {
            return false;
        }
        if self.reduce_motion() {
            self.still();
            return true;
        }
        self.time_s += self.stepped_at.map_or(0.0, |last| (now - last).max(0.0));
        self.stepped_at = Some(now);
        let rate = if self.level > self.smoothed { 0.35 } else { 0.12 };
        self.smoothed += (self.level - self.smoothed) * rate;
        self.amplitude = live_ribbon_amplitude(self.props.motion, self.smoothed);
        // Thinking drifts slowly; voices move at full pace.
        self.phase_time = self.time_s * if self.dim() { 0.35 } else { 1.6 };
        self.scheduled = true;
        true
    }

    fn dim(&self) -> bool {
        matches!(self.props.motion, LiveRibbonMotion::Thinking | LiveRibbonMotion::Waiting)
    }

    /// The strands as they stand now (`drawRibbon`): layered round strokes give the soft glow, so
    /// no blur runs per frame.
    #[must_use]
    pub fn shape(&self) -> Shape {
        let (width, mid) = (f64::from(self.props.width), f64::from(self.props.height) * 0.62);
        let steps = (self.props.width / 4.0).floor() as usize;
        let mut shape = Shape::new();
        for strand in &LIVE_RIBBON_STRANDS {
            let points: Vec<[f32; 2]> = (0..=steps)
                .map(|step| {
                    let x = step as f64 * 4.0;
                    [x as f32, ribbon_strand_y(strand, x, width, mid, self.amplitude, self.phase_time) as f32]
                })
                .collect();
            let alpha = strand.alpha * if self.dim() { 0.5 } else { 1.0 };
            for pass in ribbon_stroke_passes(strand.blur) {
                let stroke = strand.width + pass.width_delta;
                let alpha = alpha * pass.alpha_scale;
                match usize::try_from(strand.color) {
                    Ok(index) => {
                        let color = self.palette[index % self.palette.len()];
                        shape = shape.stroke(points.clone(), stroke, color.alpha(color.a * alpha));
                    }
                    // The core runs through the whole palette from left to right.
                    Err(_) => {
                        for pair in points.windows(2) {
                            let at = (pair[0][0] + pair[1][0]) / 2.0 / self.props.width;
                            let color = gradient_at(&self.palette, at);
                            let color = color.alpha(color.a * alpha);
                            shape = shape.line(pair[0], pair[1], stroke, LineCap::Butt, color);
                        }
                    }
                }
            }
        }
        shape
    }
}

/// The colour at `at` (0–1) of a gradient whose stops are evenly spaced.
fn gradient_at(stops: &[Color], at: f32) -> Color {
    let last = stops.len() - 1;
    let scaled = at.clamp(0.0, 1.0) * last as f32;
    let index = (scaled.floor() as usize).min(last.saturating_sub(1));
    stops[index].mix(stops[(index + 1).min(last)], scaled - index as f32)
}

/// Renders the wave (`LiveRibbonWave`) as it stands, both ends fading into the pill.
pub fn live_ribbon_wave(wave: &LiveRibbonWaveState) -> El {
    let LiveRibbonWaveProps { motion, colors, width, height, .. } = wave.props();
    let fade = width * 0.22;
    canvas(wave.shape())
        .key("live-ribbon-wave")
        .size(width, height)
        .a11y_hidden()
        .data(LiveRibbonWaveInfo { motion, colors })
        .clip_fade_linear(fade, 0.0, fade, 0.0)
}

/// What a `LiveOutline` was drawn with (`data-live-outline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveOutlineColors(pub AidenLiveRibbonColors);

impl LiveOutlineColors {
    /// `data-live-outline`.
    pub const fn as_str(self) -> &'static str {
        match self.0 {
            AidenLiveRibbonColors::Spectrum => "spectrum",
            AidenLiveRibbonColors::Accent => "accent",
        }
    }
}

/// Seconds the outline's colours take to go once around the window.
const LIVE_OUTLINE_TURN_S: f64 = 8.0;

/// The outline's colour stops around the window (`--live-outline-colors`).
fn outline_stops(colors: AidenLiveRibbonColors, accent: Color) -> Vec<Color> {
    match colors {
        AidenLiveRibbonColors::Spectrum => {
            let spectrum = ribbon_palette(colors, accent, accent);
            spectrum.iter().copied().chain([spectrum[0]]).collect()
        }
        AidenLiveRibbonColors::Accent => {
            let faint = accent.alpha(accent.a * 0.3);
            vec![accent, faint, accent, faint, accent]
        }
    }
}

/// A conic gradient from 12 o'clock over a `size` square, as thin wedges.
fn conic_shape(stops: &[Color], size: f32) -> Shape {
    const WEDGES: usize = 120;
    let half = size / 2.0;
    let at = |turn: f32| {
        let angle = turn * std::f32::consts::TAU;
        [half + angle.sin() * size, half - angle.cos() * size]
    };
    (0..WEDGES).fold(Shape::new(), |shape, wedge| {
        let (from, to) = (wedge as f32 / WEDGES as f32, (wedge + 1) as f32 / WEDGES as f32);
        // Each wedge runs under the next one, whose soft edge would otherwise show a seam.
        let under = to + 1.0 / WEDGES as f32;
        shape.fill(vec![[half, half], at(from), at(under)], gradient_at(stops, (from + to) / 2.0))
    })
}

/// `LiveOutline`: a soft glow around the window's edges while Live acts in Aiden. Purely visual:
/// it takes no input (the ribbon carries Take over). The colours turn around the window once in
/// eight seconds, and stand still under Reduce Motion or while the window is hidden.
pub fn live_outline(
    colors: AidenLiveRibbonColors,
    viewport: (f32, f32),
    reduce_motion: bool,
    hidden: bool,
    p: &Pal,
) -> El {
    let (width, height) = viewport;
    let stops = outline_stops(colors, p.accent);
    // Each perimeter is four strips, each a window onto the same turning square.
    let size = width.max(height) * 1.5;
    let turns = !reduce_motion && !hidden;
    let layer = |key: &'static str, depth: f32, glow: bool| {
        let strips = [
            ("top", [0.0, 0.0, width, depth], [0.0, 0.0, 0.0, depth]),
            ("bottom", [0.0, height - depth, width, depth], [0.0, depth, 0.0, 0.0]),
            ("left", [0.0, 0.0, depth, height], [0.0, 0.0, depth, 0.0]),
            ("right", [width - depth, 0.0, depth, height], [depth, 0.0, 0.0, 0.0]),
        ];
        strips.into_iter().fold(
            el().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).a11y_hidden(),
            |layer, (side, [x, y, w, h], fade)| {
                // A still square is another element: a loop that stops would spin back to rest.
                let mut turning = canvas(conic_shape(&stops, size))
                    .key(if turns { "turn" } else { "still" })
                    .absolute((width - size) / 2.0 - x, (height - size) / 2.0 - y)
                    .size(size, size);
                if turns {
                    turning = turning.looping(LoopSpec::rotation(LIVE_OUTLINE_TURN_S));
                }
                let [left, top, right, bottom] = if glow { fade } else { [0.0; 4] };
                layer.child(
                    el().key(side).absolute(x, y).size(w, h).clip_fade_linear(left, top, right, bottom).child(turning),
                )
            },
        )
    };
    let outline = el()
        .key("live-outline")
        .absolute(0.0, 0.0)
        .size(width, height)
        .a11y_hidden()
        .data(LiveOutlineColors(colors))
        // The glow's mask falls from .85 to .32 over 8 pt and to nothing at 24 pt, at .55 opacity:
        // one ramp runs the whole way and a short one lifts the edge.
        .child(layer("live-outline-glow", 24.0, true).opacity(0.55 * 0.48))
        .child(layer("live-outline-glow-edge", 8.0, true).opacity(0.2765))
        .child(layer("live-outline-ring", 2.0, false).opacity(0.9));
    popup_motion(outline, PopupMotion::Overlay, &Motion::new(reduce_motion))
}

// ---------------------------------------------------------------------------------------------
// Placement, dragging and the corner pill.

/// A per-window ribbon offset (`LiveRibbonOffset`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveRibbonOffset {
    /// Rightward drag offset.
    pub x: f64,
    /// Downward drag offset (positive brings the pill closer to the bottom edge).
    pub y: f64,
}

/// The stored offset's key for a window (`aiden.live.ribbon-offset:<window>`).
#[must_use]
pub fn live_ribbon_offset_key(window: &str) -> String {
    format!("aiden.live.ribbon-offset:{}", if window.is_empty() { "main" } else { window })
}

impl LiveRibbonOffset {
    /// Reads a stored offset; missing or malformed storage means the default place
    /// (`readLiveRibbonOffset`).
    #[must_use]
    pub fn parse(stored: Option<&str>) -> Self {
        let parsed = stored.and_then(|stored| serde_json::from_str::<serde_json::Value>(stored).ok());
        let axis = |name: &str| parsed.as_ref()?.get(name)?.as_f64().filter(|value| value.is_finite());
        match (axis("x"), axis("y")) {
            (Some(x), Some(y)) => Self { x, y },
            _ => Self::default(),
        }
    }

    /// What to store; `None` removes the stored offset (`writeLiveRibbonOffset`).
    #[must_use]
    pub fn stored(self) -> Option<String> {
        (self != Self::default()).then(|| serde_json::json!({ "x": self.x, "y": self.y }).to_string())
    }
}

/// Called when the user has put the ribbon somewhere, so the window can remember it.
#[derive(Clone)]
pub struct LiveRibbonOffsetListener(Arc<dyn Fn(LiveRibbonOffset) + Send + Sync>);

impl LiveRibbonOffsetListener {
    /// Wraps a callback.
    pub fn new(f: impl Fn(LiveRibbonOffset) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
    /// Calls the callback.
    pub fn call(&self, offset: LiveRibbonOffset) {
        (self.0)(offset);
    }
}

impl fmt::Debug for LiveRibbonOffsetListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LiveRibbonOffsetListener(..)")
    }
}

/// The ribbon's default anchor (`LiveRibbonAnchor`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRibbonAnchor {
    /// Horizontal centre of the chat column.
    pub center_x: f64,
    /// Distance from the window bottom to the pill's bottom edge.
    pub bottom: f64,
}

/// A width/height box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRibbonSize {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl LiveRibbonSize {
    /// A zero box.
    pub const ZERO: Self = Self { width: 0.0, height: 0.0 };
}

/// The placed ribbon (`left`, `bottom`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRibbonPosition {
    /// Left edge.
    pub left: f64,
    /// Bottom edge.
    pub bottom: f64,
}

/// The visible chat composer's box (`measureChatComposer`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveCornerComposer {
    /// Left edge.
    pub left: f64,
    /// Right edge.
    pub right: f64,
    /// Top edge.
    pub top: f64,
}

/// The corner dock's box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveCornerDock {
    /// Left edge.
    pub left: f64,
    /// Right edge.
    pub right: f64,
    /// Height.
    pub height: f64,
}

/// The dock container's vertical bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveCornerContainer {
    /// Top edge.
    pub top: f64,
    /// Bottom edge.
    pub bottom: f64,
}

/// A floating tools panel over the corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveCornerPanel {
    /// Left edge.
    pub left: f64,
    /// Right edge.
    pub right: f64,
}

/// The lowest the corner pill may sit, as a distance up from the container bottom
/// (`liveCornerClearance`).
#[must_use]
pub fn live_corner_clearance(
    composer: Option<LiveCornerComposer>,
    dock: LiveCornerDock,
    container: LiveCornerContainer,
    floating_panel: Option<LiveCornerPanel>,
) -> f64 {
    let Some(composer) = composer else { return 0.0 };
    let crosses = |left: f64, right: f64| dock.left < right && dock.right > left;
    if !crosses(composer.left, composer.right) {
        return 0.0;
    }
    if floating_panel.is_some_and(|panel| crosses(panel.left, panel.right)) {
        return 0.0;
    }
    let wanted = (container.bottom - composer.top + GAP_ABOVE_COMPOSER).ceil();
    let highest = (container.bottom - container.top - dock.height - EDGE_MARGIN).floor();
    wanted.min(highest).max(0.0)
}

/// The ribbon footprint: the pill and every card stacked above it (`measureLiveRibbonFootprint`).
#[must_use]
pub fn measure_live_ribbon_footprint(
    section_width: f64,
    section_height: f64,
    children: &[LiveRibbonSize],
) -> LiveRibbonSize {
    let width = children.iter().fold(section_width, |width, child| width.max(child.width));
    LiveRibbonSize { width, height: section_height }
}

/// Keeps the whole ribbon (pill and cards above it) inside the window (`placeLiveRibbon`).
#[must_use]
pub fn place_live_ribbon(
    anchor: LiveRibbonAnchor,
    offset: LiveRibbonOffset,
    size: LiveRibbonSize,
    viewport: LiveRibbonSize,
) -> LiveRibbonPosition {
    let half = size.width / 2.0;
    let min_center = half + EDGE_MARGIN;
    let max_center = (viewport.width - half - EDGE_MARGIN).max(min_center);
    let max_bottom = (viewport.height - size.height - EDGE_MARGIN).max(EDGE_MARGIN);
    LiveRibbonPosition {
        left: (anchor.center_x + offset.x).min(max_center).max(min_center),
        bottom: (anchor.bottom - offset.y).min(max_bottom).max(EDGE_MARGIN),
    }
}

/// The ribbon's per-window placement and drag state.
#[derive(Clone, Debug)]
pub struct LiveRibbonPlacementState {
    /// Default anchor.
    pub anchor: LiveRibbonAnchor,
    /// Current offset.
    pub offset: LiveRibbonOffset,
    /// Measured footprint.
    pub size: LiveRibbonSize,
    /// Window size.
    pub viewport: LiveRibbonSize,
    /// Currently dragging.
    pub dragging: bool,
    /// Offset when the drag began.
    pub drag_start: LiveRibbonOffset,
    /// Chat composer box for corner clearance.
    pub composer: Option<LiveCornerComposer>,
    /// Corner dock box.
    pub dock: LiveCornerDock,
    /// Dock container bounds.
    pub container: LiveCornerContainer,
    /// Floating tools panel over the corner.
    pub floating_panel: Option<LiveCornerPanel>,
}

impl Default for LiveRibbonPlacementState {
    fn default() -> Self {
        Self {
            anchor: LiveRibbonAnchor { center_x: 512.0, bottom: 128.0 },
            offset: LiveRibbonOffset::default(),
            size: LiveRibbonSize { width: 380.0, height: 64.0 },
            viewport: LiveRibbonSize { width: 1024.0, height: 768.0 },
            dragging: false,
            drag_start: LiveRibbonOffset::default(),
            composer: None,
            dock: LiveCornerDock { left: 0.0, right: 0.0, height: 32.0 },
            container: LiveCornerContainer { top: 0.0, bottom: 768.0 },
            floating_panel: None,
        }
    }
}

impl LiveRibbonPlacementState {
    /// Where the ribbon currently sits.
    #[must_use]
    pub fn placed(&self) -> LiveRibbonPosition {
        place_live_ribbon(self.anchor, self.offset, self.size, self.viewport)
    }

    /// Reads where the ribbon rests by default: above the chat composer, or bottom centre of a
    /// window without one (`measureLiveRibbonAnchor`).
    pub fn measure(&mut self, composer: Option<LiveCornerComposer>, viewport: LiveRibbonSize) {
        self.composer = composer;
        self.viewport = viewport;
        self.anchor = composer.map_or_else(
            || no_chat_ribbon_anchor(viewport.width),
            |composer| composer_ribbon_anchor(composer, viewport.height),
        );
    }

    /// The footprint as laid out. Returns whether it changed.
    fn set_size(&mut self, size: LiveRibbonSize) -> bool {
        let usable = size.width > 0.0 && size.height > 0.0 && size != self.size;
        if usable {
            self.size = size;
        }
        usable
    }

    /// Clears any drag offset (`onDoubleClick`).
    pub fn reset_offset(&mut self) {
        self.offset = LiveRibbonOffset::default();
        self.dragging = false;
    }

    /// Starts a drag (`onPointerDown`).
    pub fn drag_begin(&mut self) {
        self.drag_start = self.offset;
        self.dragging = true;
    }

    /// Moves the drag by the pointer travel since press; only an offset the window can show is
    /// stored, so dragging back responds at once.
    pub fn drag_to(&mut self, dx: f64, dy: f64) {
        let wanted = LiveRibbonOffset { x: self.drag_start.x + dx, y: self.drag_start.y + dy };
        let at = place_live_ribbon(self.anchor, wanted, self.size, self.viewport);
        self.offset = LiveRibbonOffset { x: at.left - self.anchor.center_x, y: self.anchor.bottom - at.bottom };
    }

    /// Ends a drag (`pointerup` / `pointercancel`): the ribbon stays where it was last shown.
    pub fn drag_end(&mut self) {
        self.dragging = false;
    }

    /// The corner pill clearance for the measured composer, dock, container and floating panel.
    #[must_use]
    pub fn corner_clearance(&self) -> f64 {
        live_corner_clearance(self.composer, self.dock, self.container, self.floating_panel)
    }
}

// ---------------------------------------------------------------------------------------------
// Menu state and helpers.

/// The ribbon's `•••` menu open state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveRibbonMenuState {
    /// The menu is open.
    pub open: bool,
    /// The voice submenu is open.
    pub voice_open: bool,
}

/// The preferences the menu edits.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveRibbonMenuPreferences {
    /// Current voice id.
    pub voice: String,
    /// Current playback speed.
    pub speed: f64,
    /// Current ribbon colours.
    pub ribbon_colors: AidenLiveRibbonColors,
}

impl Default for LiveRibbonMenuPreferences {
    fn default() -> Self {
        Self { voice: "Puck".to_owned(), speed: 1.0, ribbon_colors: AidenLiveRibbonColors::Spectrum }
    }
}

/// A preferences-change listener the ribbon calls when the user picks a voice, speed or colour.
#[derive(Clone)]
pub struct LivePreferencesListener(Arc<dyn Fn(LivePreferencesPatch) + Send + Sync>);

impl LivePreferencesListener {
    /// Wraps a callback.
    pub fn new(f: impl Fn(LivePreferencesPatch) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
    /// Calls the callback.
    pub fn call(&self, patch: LivePreferencesPatch) {
        (self.0)(patch);
    }
}

impl fmt::Debug for LivePreferencesListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LivePreferencesListener(..)")
    }
}

/// `SPEED_LABEL`: `0.75×`, `1×`, `1.25×`, `1.5×`, `2×`.
#[must_use]
pub fn speed_label(speed: f64) -> String {
    if (speed - speed.round()).abs() < 1e-9 {
        format!("{}×", speed.round() as i64)
    } else {
        let formatted = format!("{speed}");
        format!("{}×", formatted.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// The ribbon colours label.
#[must_use]
pub fn ribbon_colors_label(colors: AidenLiveRibbonColors) -> &'static str {
    match colors {
        AidenLiveRibbonColors::Spectrum => "Spectrum",
        AidenLiveRibbonColors::Accent => "Theme accent",
    }
}

/// The ribbon's preference snapshot.
#[derive(Clone, Debug)]
pub struct LiveRibbonState {
    /// Session open.
    pub listening: bool,
    /// What the Live mark shows.
    pub mark_state: LiveRibbonMark,
    /// Microphone muted.
    pub muted: bool,
    /// Chosen voice id.
    pub voice: String,
    /// Playback speed.
    pub speed: f64,
    /// Theme accent ribbon colors.
    pub accent_colors: bool,
    /// Latest user caption line.
    pub user_caption: Option<String>,
    /// Latest Live caption line.
    pub live_caption: Option<String>,
    /// Live is connecting or resuming.
    pub connecting: bool,
    /// Live is stopping or starting: End waits.
    pub busy: bool,
    /// The session's error, shown instead of the captions.
    pub error: Option<String>,
    /// The shared screen's name while one is shared.
    pub screen_source: Option<String>,
    /// Microphone input level 0–1.
    pub mic_level: f64,
    /// Output level 0–1.
    pub output_level: f64,
    /// Aiden's Reduce Motion setting.
    pub reduce_motion: bool,
    /// The document is hidden.
    pub hidden: bool,
    /// Shared menu open state (persists across frames for the current window).
    pub menu: Arc<Mutex<LiveRibbonMenuState>>,
    /// Shared placement and drag state.
    pub placement: Arc<Mutex<LiveRibbonPlacementState>>,
    /// The wave, kept while the ribbon is mounted; `None` until the ribbon first shows.
    pub wave: Arc<Mutex<Option<LiveRibbonWaveState>>>,
    /// Whether the next press of the Live shortcut ends Live; shared with the window's
    /// [`crate::live_dock::LiveDock`].
    pub stop_arm: LiveStopArm,
    /// Saves a choice from the `•••` menu. Without one the menu's choices go nowhere.
    pub preferences_listener: Option<LivePreferencesListener>,
    /// Remembers where the user dragged the ribbon.
    pub offset_listener: Option<LiveRibbonOffsetListener>,
}

impl Default for LiveRibbonState {
    fn default() -> Self {
        Self {
            listening: false,
            mark_state: LiveRibbonMark::Ready,
            muted: false,
            voice: aiden_live::aiden_live_settings::AIDEN_LIVE_DEFAULT_VOICE.to_owned(),
            speed: 1.0,
            accent_colors: false,
            user_caption: None,
            live_caption: None,
            connecting: false,
            busy: false,
            error: None,
            screen_source: None,
            mic_level: 0.0,
            output_level: 0.0,
            reduce_motion: false,
            hidden: false,
            menu: Arc::new(Mutex::new(LiveRibbonMenuState::default())),
            placement: Arc::new(Mutex::new(LiveRibbonPlacementState::default())),
            wave: Arc::new(Mutex::new(None)),
            stop_arm: LiveStopArm::default(),
            preferences_listener: None,
            offset_listener: None,
        }
    }
}

impl LiveRibbonState {
    /// The current ribbon colours.
    #[must_use]
    pub fn ribbon_colors(&self) -> AidenLiveRibbonColors {
        if self.accent_colors { AidenLiveRibbonColors::Accent } else { AidenLiveRibbonColors::Spectrum }
    }

    /// The three preferences the menu edits.
    #[must_use]
    pub fn menu_preferences(&self) -> LiveRibbonMenuPreferences {
        LiveRibbonMenuPreferences { voice: self.voice.clone(), speed: self.speed, ribbon_colors: self.ribbon_colors() }
    }

    /// Takes the session's captions: the card shows the latest line with words from each side
    /// (`latestLine`).
    pub fn set_captions(&mut self, captions: &[AssistantLiveCaption]) {
        let latest = |direction: LiveCaptionDirection| {
            captions
                .iter()
                .rev()
                .find(|caption| caption.direction == direction && !caption.text.trim().is_empty())
                .map(|caption| caption.text.clone())
        };
        self.user_caption = latest(LiveCaptionDirection::Input);
        self.live_caption = latest(LiveCaptionDirection::Output);
    }

    /// Steps the wave and asks for the next frame while it moves. Call it from the window's poll
    /// while the ribbon shows; returns whether the view must run again.
    pub fn animate_wave(&self, tx: &mut Tx) -> bool {
        let mut wave = lock(&self.wave);
        let Some(wave) = wave.as_mut() else { return false };
        let changed = wave.frame(tx.clock());
        if wave.wants_frame() {
            tx.wake_after(std::time::Duration::ZERO);
        }
        changed
    }

    /// The ribbon left the window: its wave stops and the shortcut has no End to press.
    pub fn unmount(&self) {
        *lock(&self.wave) = None;
        *lock(&self.menu) = LiveRibbonMenuState::default();
        self.stop_arm.disarm();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Actions the ribbon emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveRibbonAction {
    /// Mute or unmute the microphone.
    ToggleMute,
    /// End the session.
    End,
    /// Take control back while Live acts.
    TakeOver,
    /// Confirm a guarded action.
    Confirm,
    /// Cancel a guarded action.
    Cancel,
    /// A press landed on Confirm or Cancel (`data-live-confirm-answer`), heard before the press
    /// acts, so the window's own take-over check can let it through.
    Answering,
    /// Answer an approval.
    Allow,
    /// Deny an approval.
    Deny,
}

/// Applies a ribbon action to the activity it shows (for hosts and parity tests): the ribbon's
/// buttons emit actions the desktop controller handles the same way.
pub fn apply_live_ribbon_action(activity: Option<&LiveActivity>, action: LiveRibbonAction) {
    match (action, activity) {
        (LiveRibbonAction::TakeOver, Some(LiveActivity::Acting { take_over, .. })) => take_over(),
        (LiveRibbonAction::Confirm, Some(LiveActivity::Confirm { confirm, .. })) => confirm(),
        (LiveRibbonAction::Cancel, Some(LiveActivity::Confirm { cancel, .. })) => cancel(),
        (LiveRibbonAction::Allow, Some(LiveActivity::Approval { allow: Some(allow), .. })) => allow(),
        (LiveRibbonAction::Deny, Some(LiveActivity::Approval { deny, .. })) => deny(),
        _ => {}
    }
}

/// Computed ribbon view from the activity store and session state.
pub struct LiveRibbonView {
    /// Session state.
    pub state: LiveRibbonState,
    /// Activity currently shown.
    pub activity: Option<LiveActivity>,
}

/// Builds the ribbon view.
#[must_use]
pub fn ribbon_view(state: LiveRibbonState, activity: Option<LiveActivity>) -> LiveRibbonView {
    LiveRibbonView { state, activity }
}

/// Whether the ribbon currently shows its End button.
#[must_use]
pub fn live_ribbon_end_present(kind: LiveRibbonStateKind, activity: Option<&LiveActivity>) -> bool {
    !matches!(
        (kind, activity),
        (LiveRibbonStateKind::Acting, Some(LiveActivity::Acting { .. }))
            | (LiveRibbonStateKind::Approval, Some(LiveActivity::Approval { .. }))
            | (LiveRibbonStateKind::Confirm, Some(LiveActivity::Confirm { .. }))
    )
}

/// What a screen reader hears when the pill changes (`statusText`).
#[must_use]
pub fn status_text(
    kind: LiveRibbonStateKind,
    activity: Option<&LiveActivity>,
    muted: bool,
    connecting: bool,
) -> String {
    if connecting {
        return "Connecting…".to_owned();
    }
    match kind {
        LiveRibbonStateKind::Approval => activity
            .and_then(|a| match a {
                LiveActivity::Approval { title, .. } => Some(format!("Needs you: {title}")),
                _ => None,
            })
            .unwrap_or_else(|| "Needs you".to_owned()),
        LiveRibbonStateKind::Confirm => activity
            .and_then(|a| match a {
                LiveActivity::Confirm { label, .. } => Some(format!("Confirm: {label}")),
                _ => None,
            })
            .unwrap_or_else(|| "Confirm".to_owned()),
        LiveRibbonStateKind::Acting => activity
            .and_then(|a| match a {
                LiveActivity::Acting { label, .. } => Some(label.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "Working".to_owned()),
        LiveRibbonStateKind::Speaking => "Speaking".to_owned(),
        LiveRibbonStateKind::Thinking => "Thinking".to_owned(),
        LiveRibbonStateKind::Listening => {
            if muted {
                "Live · mic off".to_owned()
            } else {
                "Listening".to_owned()
            }
        }
    }
}

/// The words that answer what the pill asks, only when speech can answer it.
fn spoken_hint(activity: Option<&LiveActivity>) -> Option<&'static str> {
    match activity? {
        LiveActivity::Approval { voice: true, allow: Some(_), .. } => Some("Say “allow” or “deny”"),
        LiveActivity::Approval { voice: true, allow: None, .. } => Some("Say “deny”"),
        LiveActivity::Confirm { .. } => Some("Say “yes, do it”"),
        _ => None,
    }
}

fn captions_width(state: &LiveRibbonState) -> f32 {
    LIVE_RIBBON_CAPTIONS_WIDTH.min(lock(&state.placement).viewport.width as f32 - 32.0)
}

/// The card above the pill: an error, else how to answer, else the latest lines.
fn ribbon_card(view: &LiveRibbonView, p: &Pal, t: &Type) -> Option<El> {
    let card = || {
        let card = col().max_w(LIVE_RIBBON_WIDTH).px(14.0).py(10.0).gap(4.0).fill(p.popover).radius(RADII.popover);
        p.elevation.popover.iter().fold(card, |card, shadow| card.box_shadow(to_shadow(shadow)))
    };
    if let Some(error) = &view.state.error {
        let red = p.status(Tone::Red);
        return Some(
            card()
                .key("live-ribbon-error")
                .role("alert")
                .label(error.clone())
                .fill(red.surface)
                .child(text(error.clone()).font(t.small).color(red.ink).wrap()),
        );
    }
    if let Some(hint) = spoken_hint(view.activity.as_ref()) {
        return Some(card().key("live-ribbon-hint").child(text(hint).font(t.small).color(p.text2)));
    }
    let spoken = |line: &Option<String>| line.clone().filter(|line| !line.trim().is_empty());
    let (you, aiden) = (spoken(&view.state.user_caption), spoken(&view.state.live_caption));
    if you.is_none() && aiden.is_none() {
        return None;
    }
    let line = |speaker: &str, words: &str, ink: Color| {
        rich(format!("{speaker} {words}"), vec![Span::new(0, speaker.len()).weight(600.0)])
            .font(t.small)
            .color(ink)
            .wrap()
            .max_lines(2)
    };
    let width = captions_width(&view.state);
    let mut log = card().key("live-ribbon-captions").role("log").label("Live captions").live_region(LiveRegion::Polite);
    log = log.w(width).max_w(width);
    if let Some(words) = you {
        log = log.child(line("You", &words, p.text));
    }
    if let Some(words) = aiden {
        log = log.child(line("Aiden", &words, p.text2));
    }
    Some(log)
}

#[allow(clippy::too_many_arguments)]
fn menu_row_base<S: 'static>(
    key: String,
    role: &'static str,
    label: String,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .key(key)
        .role(role)
        .label(label)
        .focusable(true)
        .no_focus_ring()
        .items_center()
        .gap(8.0)
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .radius(RADII.menu)
        .fill(rune::Color::TRANSPARENT)
        .hover_fill(p.list_hover)
        .focus_fill(p.list_selection)
        .focus_default(p)
        .press_on_return()
        .on_press_tx(on_press)
        .font(t.regular)
}

const VOICE_ROW_KEY: &str = "live-ribbon-menu-voice";

fn voice_key(id: &str) -> String {
    format!("live-ribbon-voice-{id}")
}

fn speed_key(index: usize) -> String {
    format!("live-ribbon-speed-{index}")
}

fn colors_key(colors: AidenLiveRibbonColors) -> &'static str {
    match colors {
        AidenLiveRibbonColors::Spectrum => "live-ribbon-colors-spectrum",
        AidenLiveRibbonColors::Accent => "live-ribbon-colors-accent",
    }
}

/// The current voice's row, or the first when the saved voice is not in the list.
fn current_voice_key(preferences: &LiveRibbonMenuPreferences) -> String {
    let known = AIDEN_LIVE_VOICES.iter().find(|(id, _)| *id == preferences.voice).or_else(|| AIDEN_LIVE_VOICES.first());
    known.map_or_else(|| VOICE_ROW_KEY.to_owned(), |(id, _)| voice_key(id))
}

/// Whether `focused` (an element's key or path) is the element keyed `key`.
fn is_key(focused: &str, key: &str) -> bool {
    focused == key || focused.strip_suffix(key).is_some_and(|path| path.ends_with('/'))
}

/// Arrow keys, Home and End move focus between the menu's rows, stopping at the ends; the voice
/// list is its own menu, left with the left arrow.
fn menu_navigation(ev: &rune::KeyEvent, voice_open: bool, close_voice: impl FnOnce(), tx: &mut Tx) -> bool {
    let Some(focused) = tx.focused().map(str::to_owned) else { return false };
    let voices: Vec<String> =
        if voice_open { AIDEN_LIVE_VOICES.iter().map(|(id, _)| voice_key(id)).collect() } else { Vec::new() };
    let rows: Vec<String> = [VOICE_ROW_KEY.to_owned()]
        .into_iter()
        .chain((0..AIDEN_LIVE_SPEEDS.len()).map(speed_key))
        .chain(
            [AidenLiveRibbonColors::Spectrum, AidenLiveRibbonColors::Accent]
                .map(|colors| colors_key(colors).to_owned()),
        )
        .collect();
    let in_voices = voices.iter().any(|key| is_key(&focused, key));
    if in_voices && ev.key == Key::Left {
        close_voice();
        tx.focus(VOICE_ROW_KEY, true);
        return true;
    }
    let list = if in_voices { voices } else { rows };
    let at = list.iter().position(|key| is_key(&focused, key));
    let last = list.len() - 1;
    let next = match ev.key {
        Key::Down => at.map_or(0, |at| (at + 1).min(last)),
        Key::Up => at.map_or(last, |at| at.saturating_sub(1)),
        Key::Home => 0,
        Key::End => last,
        _ => return false,
    };
    focus_row(&list[next], tx);
    true
}

/// Moves focus to a row; a voice outside the list's scrolled window comes into it.
fn focus_row(key: &str, tx: &mut Tx) {
    tx.focus(key, true);
    tx.scroll_into_view_in(LIVE_RIBBON_VOICE_MENU_KEY, key);
}

/// One radio row: a check at the left of the current choice, as every Aiden menu draws it.
fn menu_radio<S: 'static>(
    key: String,
    label: &str,
    detail: Option<&str>,
    selected: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let name = detail.map_or_else(|| label.to_owned(), |detail| format!("{label} {detail}"));
    let mut item = menu_row_base::<S>(key, "menuitemradio", name, on_press, p, t).checked(selected).pl(28.0);
    if selected {
        item =
            item.child(el().absolute(8.0, 0.0).h_full().items_center().child(icon(&lucide::CHECK, 14.0).color(p.text)));
    }
    item = item.child(text(label.to_owned()).font(t.regular).color(p.text));
    if let Some(detail) = detail {
        item = item.child(text(detail.to_owned()).font(t.small).color(p.text3));
    }
    item
}

fn menu_label(key: &'static str, label: &'static str, p: &Pal, t: &Type) -> El {
    text(label).key(key).role("label").font(t.small_strong).color(p.text3).px(8.0).py(6.0)
}

/// Renders the `•••` menu's rows (`LiveRibbonMenuItems`): voice submenu, speaking speed and
/// ribbon colours. `menu.voice_open` shows the voice list below its trigger.
#[allow(clippy::too_many_arguments)]
pub fn live_ribbon_menu_items<S: 'static>(
    preferences: &LiveRibbonMenuPreferences,
    menu: &LiveRibbonMenuState,
    on_choose: impl Fn(&mut S, LivePreferencesPatch) + Clone + 'static,
    on_toggle_voice: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let voice_open = menu.voice_open;
    let toggle: std::rc::Rc<dyn Fn(&mut S)> = std::rc::Rc::new(on_toggle_voice);
    let (pressed, keyed) = (std::rc::Rc::clone(&toggle), std::rc::Rc::clone(&toggle));
    let current = current_voice_key(preferences);
    let voice_row =
        menu_row_base::<S>(VOICE_ROW_KEY.to_owned(), "menuitem", "Voice".to_owned(), move |s, _tx| pressed(s), p, t)
            .has_popup(HasPopup::Menu)
            .expanded(voice_open)
            .child(text("Voice").color(p.text))
            .child(text(preferences.voice.clone()).font(t.small).color(p.text3).truncate().grow(1.0).min_w(0.0))
            .child(icon(&lucide::CHEVRON_RIGHT, 14.0).color(p.text3))
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx| {
                // A key opens the list and moves into it, at the voice Live uses.
                let opens = matches!(ev.key, Key::Enter | Key::Right) || matches!(&ev.key, Key::Text(t) if t == " ");
                if opens {
                    if !voice_open {
                        keyed(s);
                    }
                    focus_row(&current, tx);
                }
                opens
            });
    let mut body = col().key("live-ribbon-menu-items").child(voice_row);
    if voice_open {
        let mut voices = col().key("live-ribbon-voices").role("group").label("Voice");
        for (id, character) in AIDEN_LIVE_VOICES {
            let choose = on_choose.clone();
            voices = voices.child(menu_radio::<S>(
                voice_key(id),
                id,
                Some(character),
                *id == preferences.voice,
                move |s, _tx| choose(s, LivePreferencesPatch::voice((*id).to_owned())),
                p,
                t,
            ));
        }
        let list = col()
            .key(LIVE_RIBBON_VOICE_MENU_KEY)
            .max_h(LIVE_RIBBON_VOICE_MENU_MAX_H)
            .scroll(rune::ScrollSpec::default())
            .padding(4.0)
            .child(menu_label("live-ribbon-voice-note", "New voice starts next time", p, t))
            .child(voices);
        body = body.child(attach_guard(list, LiveGuard::You));
    }
    let separator = || el().role("separator").h(1.0).my(4.0).w_full().fill(p.separator);
    let mut speeds = col().key("live-ribbon-speeds").role("group").label("Speaking speed");
    for (index, speed) in AIDEN_LIVE_SPEEDS.iter().copied().enumerate() {
        let choose = on_choose.clone();
        speeds = speeds.child(menu_radio::<S>(
            speed_key(index),
            &speed_label(speed),
            None,
            (preferences.speed - speed).abs() < 1e-9,
            move |s, _tx| choose(s, LivePreferencesPatch::speed(speed)),
            p,
            t,
        ));
    }
    let mut look = col().key("live-ribbon-colors").role("group").label("Ribbon colours");
    for colors in [AidenLiveRibbonColors::Spectrum, AidenLiveRibbonColors::Accent] {
        let choose = on_choose.clone();
        look = look.child(menu_radio::<S>(
            colors_key(colors).to_owned(),
            ribbon_colors_label(colors),
            None,
            preferences.ribbon_colors == colors,
            move |s, _tx| choose(s, LivePreferencesPatch::ribbon_colors(colors)),
            p,
            t,
        ));
    }
    body.child(separator())
        .child(menu_label("live-ribbon-speed-label", "Speaking speed", p, t))
        .child(speeds)
        .child(separator())
        .child(menu_label("live-ribbon-colors-label", "Ribbon colours", p, t))
        .child(look)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx| menu_navigation(ev, voice_open, || toggle(s), tx))
}

/// Renders the portal menu panel with its own guard (`DropdownMenuContent data-live-guard`).
#[allow(clippy::too_many_arguments)]
pub fn live_ribbon_menu<S: 'static>(
    key: &str,
    anchor: Option<&str>,
    preferences: &LiveRibbonMenuPreferences,
    menu: &LiveRibbonMenuState,
    on_choose: impl Fn(&mut S, LivePreferencesPatch) + Clone + 'static,
    on_toggle_voice: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut panel = col()
        .key(key.to_owned())
        .role("menu")
        .w(240.0)
        .gap(0.0)
        .fill(p.popover)
        .padding(4.0)
        .radius(RADII.popover)
        .raise();
    if let Some(anchor) = anchor {
        panel = panel.anchored(anchor.to_owned(), Side::Top, Align::End, 8.0);
    }
    for shadow in p.elevation.popover {
        panel = panel.box_shadow(to_shadow(shadow));
    }
    panel = attach_guard(panel, LiveGuard::You);
    panel.child(live_ribbon_menu_items::<S>(preferences, menu, on_choose, on_toggle_voice, p, t))
}

/// Renders the floating ribbon (guarded so Live's own app-control never presses it) where the
/// host put it, moved by however far the user dragged it.
///
/// While the pill asks for an answer it shows only that answer's buttons: no mute and no End, so
/// neither can be hit by mistake. Allow shows only where the approval's own card offers it.
pub fn live_ribbon<S: 'static>(
    view: &LiveRibbonView,
    on_action: impl Fn(&mut S, LiveRibbonAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let (at, anchor) = {
        let placement = lock(&view.state.placement);
        (placement.placed(), placement.anchor)
    };
    ribbon_column(view, on_action, p, t).offset((at.left - anchor.center_x) as f32, (anchor.bottom - at.bottom) as f32)
}

/// Renders the ribbon in a window-sized layer, where the window puts it: centred above the chat
/// composer (or at the window's bottom centre without one), or where the user dragged it, always
/// whole inside the window.
pub fn live_ribbon_layer<S: 'static>(
    view: &LiveRibbonView,
    viewport: (f32, f32),
    composer: Option<LiveCornerComposer>,
    on_action: impl Fn(&mut S, LiveRibbonAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let at = {
        let mut placement = lock(&view.state.placement);
        placement.measure(composer, LiveRibbonSize { width: f64::from(viewport.0), height: f64::from(viewport.1) });
        placement.placed()
    };
    let left = at.left as f32 - ribbon_width(viewport.0) / 2.0;
    el().key("live-ribbon-window")
        .absolute(0.0, 0.0)
        .size(viewport.0, viewport.1)
        .child(ribbon_column(view, on_action, p, t).pin(Some(left), None, None, Some(at.bottom as f32)))
}

/// `min(380px, 100vw - 32px)`.
fn ribbon_width(viewport: f32) -> f32 {
    LIVE_RIBBON_WIDTH.min(viewport - 32.0)
}

/// The level the wave follows: Live's voice while it speaks, yours while it listens.
fn ribbon_level(state: &LiveRibbonState, kind: LiveRibbonStateKind) -> f64 {
    match kind {
        LiveRibbonStateKind::Speaking => state.output_level,
        LiveRibbonStateKind::Listening if !state.muted => state.mic_level,
        _ => 0.0,
    }
}

/// Feeds the mounted wave what the pill shows now and draws it.
fn ribbon_wave(state: &LiveRibbonState, kind: LiveRibbonStateKind, compact: bool, p: &Pal) -> El {
    let props = LiveRibbonWaveProps {
        motion: LiveRibbonMotion::from_state(kind),
        colors: state.ribbon_colors(),
        width: if compact { 72.0 } else { 168.0 },
        height: if compact { 40.0 } else { 48.0 },
        accent: p.accent,
        ink: hex(LIVE_GLASS_INK_HEX),
    };
    let mut mounted = lock(&state.wave);
    let wave = mounted.get_or_insert_with(|| LiveRibbonWaveState::new(props, Some(state.reduce_motion), false));
    wave.set_props(props);
    wave.set_reduce_motion(Some(state.reduce_motion), false);
    wave.set_visible(!state.hidden);
    wave.set_level(ribbon_level(state, kind));
    live_ribbon_wave(wave)
}

/// What the pill says beside the wave while it is compact.
fn ribbon_words(activity: Option<&LiveActivity>, t: &Type) -> El {
    let (key, title, detail) = match activity {
        Some(LiveActivity::Acting { label, .. }) => ("acting", label.clone(), "Live is using Aiden".to_owned()),
        Some(LiveActivity::Approval { title, chat_title, allow, .. }) => {
            let detail =
                if allow.is_some() { format!("In {chat_title}") } else { format!("Open “{chat_title}” to choose") };
            ("approval", title.clone(), detail)
        }
        Some(LiveActivity::Confirm { label, .. }) => ("confirm", label.clone(), "Live is waiting for you".to_owned()),
        None => ("acting", "Working on your screen".to_owned(), "Live is using Aiden".to_owned()),
    };
    col()
        .key(format!("live-ribbon-{key}"))
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(t.semibold).color(hex(LIVE_GLASS_INK_HEX)).truncate())
        .child(text(detail).font(t.small).color(hex(LIVE_GLASS_INK_SECONDARY_HEX)).truncate())
}

fn ribbon_column<S: 'static>(
    view: &LiveRibbonView,
    on_action: impl Fn(&mut S, LiveRibbonAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let state = &view.state;
    let kind = live_ribbon_state(state.mark_state, view.activity.as_ref());
    let compact =
        !matches!(kind, LiveRibbonStateKind::Listening | LiveRibbonStateKind::Thinking | LiveRibbonStateKind::Speaking);
    let glass = glass_palette(p);
    let ink = hex(LIVE_GLASS_INK_HEX);
    let action = |key: &str, label: &str, variant: Variant, action: LiveRibbonAction| {
        let on_action = on_action.clone();
        Button::new(key, label)
            .variant(variant)
            .size(Size::Medium)
            .on_press(move |s: &mut S, _tx| on_action(s, action))
            .build(&glass, t)
    };
    let answer = |key: &str, label: &str, variant: Variant, answer: LiveRibbonAction| {
        let on_action = on_action.clone();
        mark_confirm_answer(action(key, label, variant, answer).on_any_press(move |s: &mut S, _button, at, _tx| {
            if at.x >= 0.0 && at.y >= 0.0 && at.x <= at.w && at.y <= at.h {
                on_action(s, LiveRibbonAction::Answering);
            }
        }))
    };
    let mut pill = row()
        .key("live-ribbon-pill")
        .w_full()
        .h(64.0)
        .items_center()
        .gap(8.0)
        .pl(if compact { 12.0 } else { 18.0 })
        .pr(12.0)
        .fill(hex(LIVE_GLASS_FILL_HEX).alpha(0.92))
        .backdrop_blur(20.0)
        .radius(32.0);
    for shadow in glass_shadows(p.dark) {
        pill = pill.box_shadow(shadow);
    }
    pill = pill.child(ribbon_wave(state, kind, compact, p));
    pill = pill.child(if compact {
        ribbon_words(view.activity.as_ref(), t)
    } else {
        row().key("live-ribbon-spacer").grow(1.0)
    });
    pill = match &view.activity {
        Some(LiveActivity::Acting { .. }) => {
            pill.child(action("live-ribbon-take-over", "Take over", Variant::Filled, LiveRibbonAction::TakeOver))
        }
        Some(LiveActivity::Approval { allow, .. }) => {
            let pill = pill.child(action("live-ribbon-approval-deny", "Deny", Variant::Filled, LiveRibbonAction::Deny));
            if allow.is_some() {
                pill.child(action("live-ribbon-approval-allow", "Allow", Variant::Accent, LiveRibbonAction::Allow))
            } else {
                pill
            }
        }
        Some(LiveActivity::Confirm { .. }) => pill
            .child(answer("live-ribbon-confirm-no", "Cancel", Variant::Filled, LiveRibbonAction::Cancel))
            .child(answer("live-ribbon-confirm-yes", "Confirm", Variant::Accent, LiveRibbonAction::Confirm)),
        None => pill,
    };
    if !compact {
        let menu_open = lock(&state.menu).open;
        let muted = state.muted;
        let toggle_mute = on_action.clone();
        let mut mute = Button::new("live-ribbon-mute", "Mute microphone")
            .variant(Variant::Transparent)
            .size(Size::Large)
            .icon(if muted { &lucide::MIC_OFF } else { &lucide::MIC })
            .icon_only()
            .pressed(muted)
            .tint(ink)
            .on_press(move |s: &mut S, _tx| toggle_mute(s, LiveRibbonAction::ToggleMute))
            .build(&glass, t)
            .press_on_return()
            .help(if muted { "Turn the microphone back on" } else { "Mute microphone" });
        if muted {
            mute = mute.fill(glass.control_hover);
        }
        let menu_state = Arc::clone(&state.menu);
        pill = pill.child(mute).child(
            Button::new(LIVE_RIBBON_MENU_TRIGGER_KEY, "Voice, speed and colours")
                .variant(Variant::Transparent)
                .size(Size::Large)
                .icon(&lucide::ELLIPSIS)
                .icon_only()
                .expanded(menu_open)
                .tint(ink)
                .on_press(move |_s: &mut S, _tx| {
                    let mut menu = lock(&menu_state);
                    menu.open = !menu.open;
                    menu.voice_open = false;
                })
                .build(&glass, t)
                .has_popup(HasPopup::Menu)
                .press_on_return()
                .help("Voice, speed and colours"),
        );
    }
    if live_ribbon_end_present(kind, view.activity.as_ref()) {
        let end = on_action.clone();
        let stop_arm = state.stop_arm.clone();
        // Ending is quiet but recognisable: a soft red fill and glyph.
        let red = p.support[0].fill;
        let mut button = Button::new(LIVE_RIBBON_END_KEY, "End Live")
            .variant(Variant::Transparent)
            .size(Size::Large)
            .icon(&lucide::X)
            .icon_only()
            .tint(red)
            .disabled(state.busy)
            .on_press(move |s: &mut S, _tx| end(s, LiveRibbonAction::End))
            .build(&glass, t)
            .press_on_return()
            .fill(red.alpha(0.18))
            .help("End Live (Esc)")
            .on_focus_change_any(move |focused, _tx| {
                if !focused {
                    stop_arm.disarm();
                }
            });
        if !state.busy {
            button = button.hover_fill(red.alpha(0.26));
        }
        pill = pill.child(button);
    }
    let drag = {
        let placement = Arc::clone(&state.placement);
        let listener = state.offset_listener.clone();
        move |drag: &mut rune::Drag, _tx: &mut Tx| {
            let mut placement = lock(&placement);
            match drag.phase {
                rune::Phase::Down => placement.drag_begin(),
                rune::Phase::Move => placement.drag_to(f64::from(drag.dx), f64::from(drag.dy)),
                rune::Phase::Up => {
                    placement.drag_end();
                    let offset = placement.offset;
                    drop(placement);
                    if let Some(listener) = &listener {
                        listener.call(offset);
                    }
                }
            }
        }
    };
    let reset = {
        let placement = Arc::clone(&state.placement);
        let listener = state.offset_listener.clone();
        move |_s: &mut S| {
            lock(&placement).reset_offset();
            if let Some(listener) = &listener {
                listener.call(LiveRibbonOffset::default());
            }
        }
    };
    let escape = {
        let on_action = on_action.clone();
        let stop_arm = state.stop_arm.clone();
        move |s: &mut S, ev: &rune::KeyEvent, _tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            stop_arm.disarm();
            on_action(s, LiveRibbonAction::End);
            true
        }
    };
    let pill = pill.on_drag_any(drag).on_double_press(reset).on_key(escape);
    let pill = popup_motion(pill, PopupMotion::Popover(Side::Top), &Motion::new(state.reduce_motion));

    let (width, dragging) = {
        let placement = lock(&state.placement);
        (ribbon_width(placement.viewport.width as f32), placement.dragging)
    };
    let mut ribbon = col().key(LIVE_RIBBON_KEY).role("region").label("Aiden Live").w(width).items_center().gap(8.0);
    ribbon = live_guard_region(ribbon, None, LiveGuard::You);
    if dragging {
        ribbon = ribbon.data(LiveRibbonDragging);
    }
    let mut widest = width;
    if let Some(card) = ribbon_card(view, p, t) {
        if state.error.is_none() && spoken_hint(view.activity.as_ref()).is_none() {
            widest = captions_width(state);
        }
        ribbon = ribbon.child(card);
    }
    if let Some(source) = &state.screen_source {
        let accent = p.status(Tone::Accent);
        ribbon = ribbon.child(
            row()
                .key("live-ribbon-screen")
                .items_center()
                .gap(6.0)
                .px(10.0)
                .py(4.0)
                .radius(RADII.pill)
                .fill(accent.surface)
                .child(glyph(&lucide::MONITOR, 14.0, accent.ink))
                .child(text(format!("Sharing {source}")).font(t.small).color(accent.ink)),
        );
    }
    let status = status_text(kind, view.activity.as_ref(), state.muted, state.connecting);
    // Read out, never drawn (`sr-only`).
    let status = row()
        .key("live-ribbon-status")
        .role("status")
        .label(status)
        .live_region(LiveRegion::Polite)
        .absolute(0.0, 0.0)
        .size(1.0, 1.0);
    let placement = Arc::clone(&state.placement);
    let ribbon = ribbon.child(pill).child(status).on_layout_any(move |[_, _, w, h], tx| {
        let size = LiveRibbonSize { width: f64::from(w.max(widest)), height: f64::from(h) };
        if !lock(&placement).set_size(size) {
            tx.live_only();
        }
    });

    let menu_snapshot = lock(&state.menu).clone();
    let layer = col().key("live-ribbon-layer").w(width).items_center().child(ribbon);
    // The pill drops its `•••` button while it asks for an answer, and the menu goes with it.
    if !menu_snapshot.open || compact {
        return layer;
    }
    // The menu is portaled out of the ribbon so it carries the guard itself.
    let chosen = Arc::clone(&state.menu);
    let listener = state.preferences_listener.clone();
    let on_choose = move |_s: &mut S, patch: LivePreferencesPatch| {
        // Speed and colours keep the menu open, so a few can be tried in a row.
        if patch.voice.is_some() {
            *lock(&chosen) = LiveRibbonMenuState::default();
        }
        if let Some(listener) = &listener {
            listener.call(patch);
        }
    };
    let voice_state = Arc::clone(&state.menu);
    let on_toggle_voice = move |_s: &mut S| {
        let mut menu = lock(&voice_state);
        menu.voice_open = !menu.voice_open;
    };
    let menu = live_ribbon_menu::<S>(
        LIVE_RIBBON_MENU_KEY,
        Some(LIVE_RIBBON_MENU_TRIGGER_KEY),
        &state.menu_preferences(),
        &menu_snapshot,
        on_choose,
        on_toggle_voice,
        p,
        t,
    );
    let dismissed = Arc::clone(&state.menu);
    layer.child(menu.modal_tx(true, move |_s: &mut S, tx: &mut Tx| {
        *lock(&dismissed) = LiveRibbonMenuState::default();
        let ring = tx.focus_visible();
        tx.focus(LIVE_RIBBON_MENU_TRIGGER_KEY, ring);
    }))
}

/// Attached to the ribbon root while a drag is in progress (`data-dragging`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveRibbonDragging;

/// The default anchor for a window with no chat composer (`measureLiveRibbonAnchor` with no
/// composer): window bottom centre.
#[must_use]
pub fn no_chat_ribbon_anchor(viewport_width: f64) -> LiveRibbonAnchor {
    LiveRibbonAnchor { center_x: viewport_width / 2.0, bottom: 24.0 }
}

/// The anchor for a chat composer (`measureLiveRibbonAnchor` with a composer box).
#[must_use]
pub fn composer_ribbon_anchor(composer: LiveCornerComposer, viewport_height: f64) -> LiveRibbonAnchor {
    LiveRibbonAnchor {
        center_x: (composer.left + composer.right) / 2.0,
        bottom: EDGE_MARGIN.max(viewport_height - composer.top + GAP_ABOVE_COMPOSER),
    }
}
