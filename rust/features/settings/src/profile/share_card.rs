//! The profile snapshot (`renderer/components/usage/profile-share-card.tsx`): a 1200×1600 card
//! with the profile name and aggregate usage only. React draws an SVG and rasterises it in the
//! page; Rune draws the same coordinates as elements, so the preview and the exported pixels are
//! one drawing ([`profile_share_card`] and [`profile_share_pixels`]).
//!
//! Provider and model ids never reach the card: it reads the labels alone.

use aiden_limits::profile_share_data::{
    PROFILE_SHARE_HEIGHT, PROFILE_SHARE_WIDTH, ProfileShareData, build_profile_share_data,
};
use aiden_limits::usage_profile_data::{ActivityMonthLabel, compact_number};
use aiden_limits::usage_store::UsageSummary;
use aiden_ui::Pal;
use rune::{Color, El, TextStyle, el, row, text};

/// The card's key.
pub const PROFILE_SHARE_CARD_KEY: &str = "profile-share-card";
/// The box the name is cut to.
pub const PROFILE_SHARE_NAME_CLIP_KEY: &str = "profile-share-name-clip";
/// The boxes the model names are cut to: `profile-share-model-clip-<n>`.
pub const PROFILE_SHARE_MODEL_CLIP_KEY: &str = "profile-share-model-clip";

/// Heatmap fill opacities by level.
const LEVEL_OPACITY: [f32; 5] = [1.0, 0.24, 0.42, 0.68, 1.0];
/// Token mix fill opacities.
const MIX_OPACITY: [f32; 4] = [1.0, 0.72, 0.48, 0.28];
/// Room for a line of text that has no box of its own.
const LINE_ROOM: f32 = 700.0;

/// `truncate`: direction controls removed, whitespace collapsed, and
/// at most `maximum` characters with an ellipsis. The host folds compatibility forms (NFKC) when it
/// takes the snapshot.
fn truncate(value: &str, maximum: usize) -> String {
    let visible: String = value
        .chars()
        .filter(
            |c| !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        )
        .collect();
    let normalized = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= maximum {
        return normalized;
    }
    let mut cut: String = normalized.chars().take(maximum.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// `textAnchor`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor {
    Start,
    End,
}

/// How a line of text is set: size, weight, letter spacing and colour, in card units.
#[derive(Clone, Copy)]
struct Line {
    size: f32,
    weight: f32,
    spacing: f32,
    color: Color,
}

impl Line {
    fn new(size: f32, color: Color) -> Self {
        Self { size, weight: 400.0, spacing: 0.0, color }
    }
    fn weight(self, weight: f32) -> Self {
        Self { weight, ..self }
    }
    fn spacing(self, spacing: f32) -> Self {
        Self { spacing, ..self }
    }
}

/// Places card coordinates at `scale`.
struct Canvas {
    scale: f32,
    root: El,
}

impl Canvas {
    fn push(&mut self, child: El) {
        let root = std::mem::replace(&mut self.root, el());
        self.root = root.child(child);
    }

    fn rect(&mut self, [x, y, w, h]: [f32; 4], radius: f32, fill: Color) {
        let k = self.scale;
        self.push(el().absolute(x * k, y * k).size(w * k, h * k).radius(radius * k).fill(fill));
    }

    fn line_box(&self, value: String, line: Line) -> El {
        let k = self.scale;
        text(value)
            .font(TextStyle {
                line_height: line.size * 1.2 * k,
                tracking: line.spacing * k,
                ..TextStyle::new(line.size * k, line.weight)
            })
            .color(line.color)
            .nowrap()
    }

    /// Text whose baseline sits at `y`, as SVG places it.
    fn text(&mut self, x: f32, y: f32, anchor: Anchor, value: impl Into<String>, line: Line) {
        let k = self.scale;
        let top = (y - line.size * 0.96) * k;
        let content = self.line_box(value.into(), line);
        let holder = match anchor {
            Anchor::Start => row().absolute(x * k, top).w(LINE_ROOM * k).child(content),
            Anchor::End => row().absolute((x - LINE_ROOM) * k, top).w(LINE_ROOM * k).justify_end().child(content),
        };
        self.push(holder);
    }

    /// [`Self::text`] cut to `clip` (`clipPath`).
    fn clipped(&mut self, key: String, clip: [f32; 4], y: f32, value: String, line: Line) {
        let k = self.scale;
        let [left, top, width, height] = clip;
        let content = self.line_box(value, line);
        self.push(
            el().key(key)
                .absolute(left * k, top * k)
                .size(width * k, height * k)
                .clip_rounded(0.0)
                .child(row().absolute(0.0, (y - line.size * 0.96 - top) * k).w(width * k).child(content)),
        );
    }
}

/// Month labels at least three weeks apart.
fn spaced_months(months: &[ActivityMonthLabel]) -> Vec<&ActivityMonthLabel> {
    let mut visible: Vec<&ActivityMonthLabel> = Vec::new();
    for month in months {
        if visible.last().is_none_or(|previous| month.week_index - previous.week_index >= 3) {
            visible.push(month);
        }
    }
    visible
}

fn activity(canvas: &mut Canvas, data: &ProfileShareData, accent: Color, p: &Pal) {
    const PITCH: f32 = 17.0;
    const CELL: f32 = 12.0;
    const GRID_Y: f32 = 740.0;
    canvas.rect([72.0, 575.0, 1056.0, 400.0], 28.0, p.popover);
    canvas.text(104.0, 630.0, Anchor::Start, "Model activity", Line::new(27.0, p.text).weight(620.0));
    let days = if data.activity_active_days == "1" { "day" } else { "days" };
    canvas.text(
        104.0,
        665.0,
        Anchor::Start,
        format!("{} · {} active {days}", data.activity_range_label, data.activity_active_days),
        Line::new(19.0, p.text2),
    );
    let weeks = data.calendar.week_count as f32;
    let grid_w = weeks * CELL + (weeks - 1.0).max(0.0) * (PITCH - CELL);
    let grid_x = 630.0 - grid_w / 2.0;
    for month in spaced_months(&data.calendar.months) {
        let x = grid_x + month.week_index as f32 * PITCH;
        canvas.text(x, 718.0, Anchor::Start, month.label.clone(), Line::new(16.0, p.text3));
    }
    for (index, label) in ["Mon", "Wed", "Fri"].into_iter().enumerate() {
        let y = GRID_Y + (index as f32 * 2.0 + 1.0) * PITCH + 10.0;
        canvas.text(grid_x - 18.0, y, Anchor::End, label, Line::new(15.0, p.text3));
    }
    let level_fill = |level: u8| {
        if level == 0 { p.control } else { accent.alpha(LEVEL_OPACITY.get(usize::from(level)).copied().unwrap_or(1.0)) }
    };
    for (index, cell) in data.calendar.cells.iter().enumerate().filter(|(_, cell)| cell.in_range) {
        let at = [grid_x + (index / 7) as f32 * PITCH, GRID_Y + (index % 7) as f32 * PITCH, CELL, CELL];
        canvas.rect(at, 2.5, level_fill(cell.level));
    }
    canvas.text(865.0, 928.0, Anchor::Start, "Less", Line::new(15.0, p.text3));
    for level in 0..5_u8 {
        canvas.rect([907.0 + f32::from(level) * 22.0, 918.0, 12.0, 12.0], 2.5, level_fill(level));
    }
    canvas.text(1023.0, 928.0, Anchor::Start, "More", Line::new(15.0, p.text3));
}

fn token_mix(canvas: &mut Canvas, data: &ProfileShareData, accent: Color, p: &Pal) {
    let total: f64 = data.token_mix.iter().map(|item| item.value).sum();
    canvas.rect([72.0, 1005.0, 510.0, 490.0], 28.0, p.sidebar);
    canvas.text(104.0, 1062.0, Anchor::Start, "Token mix", Line::new(27.0, p.text).weight(620.0));
    canvas.text(550.0, 1062.0, Anchor::End, format!("{} total", data.reported_tokens), Line::new(19.0, p.text2));
    canvas.rect([104.0, 1100.0, 446.0, 14.0], 7.0, p.control);
    let mut offset = 0.0;
    for (index, item) in data.token_mix.iter().enumerate() {
        let share = if total > 0.0 { (item.value / total) as f32 } else { 0.0 };
        let fill = accent.alpha(MIX_OPACITY.get(index).copied().unwrap_or(1.0));
        if share > 0.0 {
            canvas.rect([104.0 + offset, 1100.0, share * 446.0, 14.0], 0.0, fill);
            offset += share * 446.0;
        }
        let y = 1170.0 + index as f32 * 72.0;
        canvas.rect([106.0, y - 12.0, 12.0, 12.0], 6.0, fill);
        canvas.text(132.0, y, Anchor::Start, item.label, Line::new(20.0, p.text));
        canvas.text(
            550.0,
            y,
            Anchor::End,
            format!("{} · {:.1}%", compact_number(item.value), share * 100.0),
            Line::new(18.0, p.text2),
        );
        canvas.rect([132.0, y + 18.0, 418.0, 7.0], 3.5, p.control);
        canvas.rect([132.0, y + 18.0, share * 418.0, 7.0], 3.5, fill);
    }
}

fn top_models(canvas: &mut Canvas, data: &ProfileShareData, accent: Color, p: &Pal) {
    canvas.rect([618.0, 1005.0, 510.0, 490.0], 28.0, p.sidebar);
    canvas.text(650.0, 1062.0, Anchor::Start, "Top models", Line::new(27.0, p.text).weight(620.0));
    canvas.text(1096.0, 1062.0, Anchor::End, "By requests", Line::new(19.0, p.text2));
    if data.top_models.is_empty() {
        canvas.text(650.0, 1140.0, Anchor::Start, "No model calls yet", Line::new(20.0, p.text2));
    }
    let maximum = data.top_models.iter().map(|model| model.requests).fold(0.0, f64::max);
    for (index, model) in data.top_models.iter().enumerate() {
        let y = 1135.0 + index as f32 * 70.0;
        let share = if maximum > 0.0 { (model.requests / maximum).min(1.0) as f32 } else { 0.0 };
        canvas.text(650.0, y, Anchor::Start, (index + 1).to_string(), Line::new(19.0, p.text3));
        canvas.clipped(
            format!("{PROFILE_SHARE_MODEL_CLIP_KEY}-{index}"),
            [686.0, y - 30.0, 322.0, 44.0],
            y,
            truncate(&model.model_label, 20),
            Line::new(20.0, p.text).weight(560.0),
        );
        canvas.text(1096.0, y, Anchor::End, compact_number(model.requests), Line::new(18.0, p.text2));
        canvas.rect([686.0, y + 18.0, 410.0, 7.0], 3.5, p.control);
        canvas.rect([686.0, y + 18.0, share * 410.0, 7.0], 3.5, accent.alpha(0.74));
        let place = if model.local { " · Local" } else { "" };
        canvas.text(
            686.0,
            y + 48.0,
            Anchor::Start,
            format!("{}{place}", truncate(&model.provider_label, 28)),
            Line::new(15.0, p.text3),
        );
    }
}

/// `ProfileShareCard`, `width` points wide and 3:4.
pub fn profile_share_card(name: &str, summary: &UsageSummary, width: f32, p: &Pal) -> El {
    let data = build_profile_share_data(name, summary);
    let display_name = truncate(&data.name, 24);
    let (card_w, card_h) = (PROFILE_SHARE_WIDTH as f32, PROFILE_SHARE_HEIGHT as f32);
    let scale = width / card_w;
    let accent = p.accent;
    let mut canvas = Canvas {
        scale,
        root: el()
            .key(PROFILE_SHARE_CARD_KEY)
            .role("img")
            .label(format!("{display_name}'s Aiden model usage profile"))
            .description(
                "A private summary with reported tokens, requests, streaks, model activity, token mix, and top models.",
            )
            .size(card_w * scale, card_h * scale)
            .clip_rounded(0.0)
            .fill(p.background),
    };
    canvas.text(
        72.0,
        84.0,
        Anchor::Start,
        "AIDEN AGENT · MODEL USAGE",
        Line::new(23.0, p.text2).weight(600.0).spacing(2.8),
    );
    canvas.text(1128.0, 84.0, Anchor::End, data.range_label.clone(), Line::new(23.0, p.text2));
    canvas.clipped(
        PROFILE_SHARE_NAME_CLIP_KEY.to_owned(),
        [72.0, 105.0, 1056.0, 64.0],
        154.0,
        display_name,
        Line::new(48.0, p.text).weight(650.0),
    );
    canvas.text(72.0, 230.0, Anchor::Start, "REPORTED TOKENS", Line::new(21.0, p.text2).weight(600.0).spacing(1.6));
    canvas.text(
        72.0,
        334.0,
        Anchor::Start,
        data.reported_tokens.clone(),
        Line::new(104.0, p.text).weight(650.0).spacing(-3.0),
    );
    canvas.text(
        1128.0,
        322.0,
        Anchor::End,
        format!("{} token coverage", data.token_coverage),
        Line::new(22.0, p.text2),
    );
    canvas.text(
        1128.0,
        354.0,
        Anchor::End,
        "Local and unmetered calls still count as activity",
        Line::new(18.0, p.text3),
    );
    canvas.rect([72.0, 400.0, 1056.0, 145.0], 28.0, p.popover);
    for x in [336.0, 600.0, 864.0] {
        canvas.rect([x - 0.5, 430.0, 1.0, 85.0], 0.0, p.separator);
    }
    let figures = [
        ("REQUESTS", &data.requests),
        ("ACTIVE DAYS", &data.active_days),
        ("CURRENT STREAK", &data.current_streak),
        ("BEST STREAK", &data.longest_streak),
    ];
    for (index, (label, value)) in figures.into_iter().enumerate() {
        let x = 104.0 + index as f32 * 264.0;
        canvas.text(x, 450.0, Anchor::Start, label, Line::new(18.0, p.text2).weight(600.0).spacing(1.2));
        canvas.text(x, 500.0, Anchor::Start, value.clone(), Line::new(38.0, p.text).weight(620.0));
    }
    activity(&mut canvas, &data, accent, p);
    token_mix(&mut canvas, &data, accent, p);
    top_models(&mut canvas, &data, accent, p);
    canvas.text(
        72.0,
        1554.0,
        Anchor::Start,
        "PRIVATE · GENERATED ON THIS DEVICE · NO PROMPTS OR CHAT CONTENT",
        Line::new(18.0, p.text3),
    );
    canvas.rect([1101.0, 1541.0, 14.0, 14.0], 7.0, accent);
    canvas.text(1090.0, 1554.0, Anchor::End, "Aiden", Line::new(18.0, p.text2));
    canvas.root
}

/// The snapshot's pixels: [`PROFILE_SHARE_WIDTH`] × [`PROFILE_SHARE_HEIGHT`], RGBA8.
pub struct ProfileSharePixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct CardState {
    name: String,
    summary: UsageSummary,
    pal: Pal,
}

/// Draws the card offscreen at its full size (`profileShareSvgToPng`). `None` when no graphics
/// adapter is available.
pub fn profile_share_pixels(name: &str, summary: &UsageSummary, p: &Pal) -> Option<ProfileSharePixels> {
    let (width, height) = (PROFILE_SHARE_WIDTH, PROFILE_SHARE_HEIGHT);
    let state = CardState { name: name.to_owned(), summary: summary.clone(), pal: *p };
    let view = |s: &CardState, _cx: &mut rune::Cx<CardState>| {
        profile_share_card(&s.name, &s.summary, PROFILE_SHARE_WIDTH as f32, &s.pal)
    };
    let mut rt = rune::Runtime::new(state, view, (width as f32, height as f32), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).ok()?;
    let mut renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
    let target = rune::render::Offscreen::new(&gpu.device, width, height);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    Some(ProfileSharePixels { width, height, rgba: target.read(&gpu.device) })
}
