//! Native `<Chart>`, `<Sparkline>` and `<Heatmap>` (`renderer/components/aiden-ui/chart.tsx`).
//!
//! React draws `<Chart>` with Chart.js on a canvas in the live `--chart-1…8` tokens and keeps the
//! numbers in a screen-reader table. Rune has no Chart.js, so this module draws the same marks with
//! Rune shapes, using Chart.js's own defaults for the parts the TS config leaves to it: nice linear
//! ticks (at most 11), a category axis with 80 % category and 90 % bar widths (line and area
//! points on the grid edge to edge, `offset: false`), `tension: 0.3`
//! spline curves, 2 px points, the legend's 10 px boxes, and pie and doughnut slices from 12
//! o'clock with a 50 % doughnut cutout. Labels are Rune text in the secondary text colour, and the
//! value grid is the separator colour, as `chart.tsx` resolves them. Hovering a mark shows
//! Chart.js's default tooltip (`nearest` with `intersect`, scatter's `point` mode) with
//! `chart.tsx`'s `"<series>: <value>"` label.

use aiden_markdown::MarkdownTheme;
use aiden_ui::pal::Pal;
use rune::{El, LineCap, Path, Shape, TextStyle, canvas_with, col, el, row, text};

use std::rc::Rc;

use crate::host::TranscriptHost;
use crate::ui::ChartHover;
use crate::visuals::{as_number, as_string, chart_color, format_cell};

/// Chart.js's default font size (`Chart.defaults.font.size`).
const CHART_FONT_SIZE: f32 = 12.0;
/// Chart.js's default line height (1.2 em).
const CHART_LINE_HEIGHT: f32 = CHART_FONT_SIZE * 1.2;
/// `maxTicksLimit`'s default.
const MAX_TICKS: usize = 11;
/// Legend `padding` (around and between items) and `boxWidth: 10` from `chart.tsx`.
const LEGEND_PADDING: f32 = 10.0;
const LEGEND_BOX: f32 = 10.0;
/// Tick label padding beside the axes (`ticks.padding`).
const TICK_PADDING: f32 = 3.0;
/// Category and bar percentages (`categoryPercentage`, `barPercentage`).
const CATEGORY_PERCENTAGE: f32 = 0.8;
const BAR_PERCENTAGE: f32 = 0.9;
/// `borderRadius: 4` on bars; `pointRadius: 2` on lines and areas, Chart.js's 3 on scatter.
const BAR_RADIUS: f32 = 4.0;
const LINE_POINT_RADIUS: f32 = 2.0;
const SCATTER_POINT_RADIUS: f32 = 3.0;
const LINE_WIDTH: f32 = 2.0;
const TENSION: f32 = 0.3;

/// One `<Chart>` resolved from its props (`AidenUiChart`'s inputs after `seriesFor`).
pub(crate) struct ChartSpec<'a> {
    pub key: &'a str,
    pub kind: &'a str,
    pub rows: &'a [serde_json::Value],
    pub x_key: &'a str,
    pub series: &'a [(String, String)],
    pub stacked: bool,
    pub height: f64,
    pub format: Option<&'a serde_json::Value>,
    pub label: &'a str,
}

fn font(theme: &MarkdownTheme) -> TextStyle {
    TextStyle { size: CHART_FONT_SIZE, line_height: CHART_LINE_HEIGHT, ..theme.ty.small }
}

/// `--chart-N` with `alpha` (`withAlpha`).
fn with_alpha(color: rune::Color, alpha: f32) -> rune::Color {
    color.alpha(alpha)
}

/// `AidenUiChart`: the drawn chart and its screen-reader table.
pub(crate) fn chart<H: TranscriptHost + 'static>(
    spec: &ChartSpec<'_>,
    theme: &MarkdownTheme,
    hover: Option<&ChartHover>,
) -> El {
    let p = theme.pal;
    let height = spec.height.clamp(120.0, 600.0) as f32;
    let radial = matches!(spec.kind, "pie" | "donut");
    let colors: Vec<rune::Color> = (0..spec.series.len().max(spec.rows.len())).map(|i| chart_color(i, &p)).collect();
    let legend_items: Vec<(String, rune::Color, Option<rune::Color>)> = if radial {
        spec.rows.iter().enumerate().map(|(i, r)| (as_string(r.get(spec.x_key)), colors[i], Some(p.popover))).collect()
    } else {
        spec.series
            .iter()
            .enumerate()
            .map(|(i, (_, label))| {
                let c = chart_color(i, &p);
                match spec.kind {
                    "area" => (label.clone(), with_alpha(c, 0.2), Some(c)),
                    "line" => (label.clone(), c, Some(c)),
                    _ => (label.clone(), c, None),
                }
            })
            .collect()
    };
    let show_legend = radial || spec.series.len() > 1;
    let legend_h = if show_legend { CHART_FONT_SIZE + LEGEND_PADDING * 2.0 } else { 0.0 };
    let body_h = (height - legend_h).max(1.0);

    let mut area = col().key(format!("{}-area", spec.key)).w_full().h(height).min_w(0.0);
    if show_legend {
        area = area.child(legend(spec.key, &legend_items, theme));
    }
    let canvas_label = if spec.label.is_empty() { "Chart".to_owned() } else { spec.label.to_owned() };
    let plot = if radial {
        radial_canvas::<H>(spec, body_h, theme, canvas_label, hover)
    } else {
        cartesian::<H>(spec, body_h, theme, canvas_label, hover)
    };
    col()
        .key(spec.key.to_owned())
        .role("figure")
        .w_full()
        .min_w(0.0)
        .child(area.child(plot))
        .child(sr_table(spec, theme))
}

fn legend(key: &str, items: &[(String, rune::Color, Option<rune::Color>)], theme: &MarkdownTheme) -> El {
    let p = theme.pal;
    let mut r = row()
        .key(format!("{key}-legend"))
        .w_full()
        .flex_wrap()
        .justify_center()
        .items_center()
        .gap(LEGEND_PADDING)
        .py(LEGEND_PADDING)
        .a11y_hidden();
    for (i, (label, fill, border)) in items.iter().enumerate() {
        let (fill, border) = (*fill, *border);
        let swatch = canvas_with(move |[w, h], _| {
            let mut s = Shape::new().rect([0.0, 0.0, w, h], fill);
            if let Some(b) = border {
                let pts = vec![[0.5, 0.5], [w - 0.5, 0.5], [w - 0.5, h - 0.5], [0.5, h - 0.5], [0.5, 0.5]];
                s = s.stroke(pts, 1.0, b);
            }
            s
        })
        .w(LEGEND_BOX)
        .h(CHART_FONT_SIZE);
        r = r.child(
            row()
                .key(format!("{key}-legend-{i}"))
                .items_center()
                .gap(LEGEND_PADDING)
                .child(swatch)
                .child(text(label.clone()).font(font(theme)).color(p.text2).nowrap()),
        );
    }
    r
}

/// Chart.js `niceNum(range, round = false)`.
fn nice_num(range: f64) -> f64 {
    if !(range.is_finite() && range > 0.0) {
        return 1.0;
    }
    let exponent = range.log10().floor();
    let fraction = range / 10f64.powf(exponent);
    let nice = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * 10f64.powf(exponent)
}

/// Chart.js `generateTicks` for a linear scale: evenly spaced nice ticks covering `min..max`.
fn nice_ticks(min: f64, max: f64, max_ticks: usize) -> Vec<f64> {
    let (mut min, mut max) = (min, max);
    if !(min.is_finite() && max.is_finite()) {
        (min, max) = (0.0, 1.0);
    }
    if min == max {
        max += 1.0;
        min -= 1.0;
    }
    let max_spaces = (max_ticks.max(2) - 1) as f64;
    let mut spacing = nice_num((max - min) / max_spaces);
    let mut nice_min = (min / spacing).floor() * spacing;
    let mut nice_max = (max / spacing).ceil() * spacing;
    let spaces = ((nice_max - nice_min) / spacing).round();
    if spaces > max_spaces {
        spacing = nice_num(spaces * spacing / max_spaces);
        nice_min = (min / spacing).floor() * spacing;
        nice_max = (max / spacing).ceil() * spacing;
    }
    let count = ((nice_max - nice_min) / spacing).round().max(1.0) as usize;
    // Rounds away float noise (0.30000000000000004) the way Chart.js's `almostWhole` does.
    let decimals = (-spacing.log10().floor()).max(0.0) as i32 + 1;
    let scale = 10f64.powi(decimals);
    (0..=count).map(|i| ((nice_min + spacing * i as f64) * scale).round() / scale).collect()
}

/// Cartesian values per series per row (`asNumber(row[key], NaN)`).
fn values(spec: &ChartSpec<'_>) -> Vec<Vec<f64>> {
    spec.series.iter().map(|(k, _)| spec.rows.iter().map(|r| as_number(r.get(k), f64::NAN)).collect()).collect()
}

/// The value range the y axis covers, stacked or not, from zero for bars.
fn value_range(spec: &ChartSpec<'_>, data: &[Vec<f64>]) -> (f64, f64) {
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
    if spec.stacked {
        for i in 0..spec.rows.len() {
            let (mut pos, mut neg) = (0.0, 0.0);
            for s in data {
                let v = s[i];
                if v.is_finite() {
                    if v >= 0.0 { pos += v } else { neg += v }
                }
            }
            min = min.min(neg).min(pos);
            max = max.max(pos).max(neg);
        }
    } else {
        for v in data.iter().flatten().filter(|v| v.is_finite()) {
            min = min.min(*v);
            max = max.max(*v);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return (0.0, 1.0);
    }
    if spec.kind == "bar" { (min.min(0.0), max.max(0.0)) } else { (min, max) }
}

fn max_ticks_for(plot_h: f32) -> usize {
    ((plot_h / CHART_LINE_HEIGHT).ceil() as usize).clamp(2, MAX_TICKS)
}

fn tick_label(value: f64, format: Option<&serde_json::Value>) -> String {
    format_cell(Some(&serde_json::json!(value)), format)
}

/// A circle as four cubic arcs.
fn circle(c: [f32; 2], r: f32) -> Path {
    const K: f32 = 0.552_284_8;
    let [x, y] = c;
    let k = r * K;
    Path::new()
        .move_to([x + r, y])
        .cubic_to([x + r, y + k], [x + k, y + r], [x, y + r])
        .cubic_to([x - k, y + r], [x - r, y + k], [x - r, y])
        .cubic_to([x - r, y - k], [x - k, y - r], [x, y - r])
        .cubic_to([x + k, y - r], [x + r, y - k], [x + r, y])
        .close()
}

/// Chart.js `splineCurve` control points for each point of a run.
fn spline(points: &[[f32; 2]]) -> Vec<([f32; 2], [f32; 2])> {
    let n = points.len();
    (0..n)
        .map(|i| {
            let cur = points[i];
            let prev = if i == 0 { cur } else { points[i - 1] };
            let next = if i + 1 == n { cur } else { points[i + 1] };
            let d01 = ((cur[0] - prev[0]).powi(2) + (cur[1] - prev[1]).powi(2)).sqrt();
            let d12 = ((next[0] - cur[0]).powi(2) + (next[1] - cur[1]).powi(2)).sqrt();
            let total = d01 + d12;
            let (s01, s12) = if total > 0.0 { (d01 / total, d12 / total) } else { (0.0, 0.0) };
            let (fa, fb) = (TENSION * s01, TENSION * s12);
            let (dx, dy) = (next[0] - prev[0], next[1] - prev[1]);
            ([cur[0] - fa * dx, cur[1] - fa * dy], [cur[0] + fb * dx, cur[1] + fb * dy])
        })
        .collect()
}

fn curve(points: &[[f32; 2]], top: f32, bottom: f32) -> Path {
    let cps = spline(points);
    let clamp = |p: [f32; 2]| [p[0], p[1].clamp(top, bottom)];
    let mut path = Path::new().move_to(points[0]);
    for i in 1..points.len() {
        path = path.cubic_to(clamp(cps[i - 1].1), clamp(cps[i].0), points[i]);
    }
    path
}

/// One drawn mark Chart.js can hover.
#[derive(Clone, Copy, Debug)]
enum Mark {
    /// A line, area or scatter point and its drawn radius.
    Point { c: [f32; 2], r: f32 },
    /// A bar, its corner radii, and its value end (`tooltipPosition()`).
    Bar { rect: [f32; 4], radii: [f32; 4], tip: [f32; 2] },
    /// A pie or doughnut slice from `start` sweeping `sweep` radians clockwise.
    Arc { c: [f32; 2], r_in: f32, r_out: f32, start: f32, sweep: f32 },
}

impl Mark {
    /// `inRange`: inside a bar or slice; a point within its radius plus `hitRadius: 1`.
    fn contains(&self, x: f32, y: f32) -> bool {
        match *self {
            Mark::Point { c, r } => (x - c[0]).powi(2) + (y - c[1]).powi(2) < (r + 1.0).powi(2),
            Mark::Bar { rect: [bx, by, bw, bh], .. } => x >= bx && x <= bx + bw && y >= by && y <= by + bh,
            Mark::Arc { c, r_in, r_out, start, sweep } => {
                let d = ((x - c[0]).powi(2) + (y - c[1]).powi(2)).sqrt();
                let angle = (y - c[1]).atan2(x - c[0]);
                let from_start = (angle - start).rem_euclid(std::f32::consts::TAU);
                d >= r_in && d <= r_out && from_start <= sweep
            }
        }
    }

    /// `getCenterPoint()`, which `nearest` measures from.
    fn center(&self) -> [f32; 2] {
        match *self {
            Mark::Point { c, .. } => c,
            Mark::Bar { rect: [x, y, w, h], .. } => [x + w / 2.0, y + h / 2.0],
            Mark::Arc { .. } => self.anchor(),
        }
    }

    /// `tooltipPosition()`: a point's centre, a bar's value end, a slice's middle.
    fn anchor(&self) -> [f32; 2] {
        match *self {
            Mark::Point { c, .. } => c,
            Mark::Bar { tip, .. } => tip,
            Mark::Arc { c, r_in, r_out, start, sweep } => {
                let (a, r) = (start + sweep / 2.0, (r_in + r_out) / 2.0);
                [c[0] + r * a.cos(), c[1] + r * a.sin()]
            }
        }
    }
}

/// A mark with the `(dataset, row)` it draws.
#[derive(Clone, Copy, Debug)]
struct Placed {
    dataset: usize,
    index: usize,
    mark: Mark,
}

/// Chart.js's hover pick: `nearest` with `intersect` (the marks under the pointer closest to it,
/// ties kept), or every mark under it for scatter's `point` mode.
fn pick(marks: &[Placed], x: f32, y: f32, every: bool) -> Vec<(usize, usize)> {
    let hits: Vec<&Placed> = marks.iter().filter(|m| m.mark.contains(x, y)).collect();
    if every {
        return hits.iter().map(|m| (m.dataset, m.index)).collect();
    }
    let dist = |m: &Placed| {
        let c = m.mark.center();
        ((x - c[0]).powi(2) + (y - c[1]).powi(2)).sqrt()
    };
    let best = hits.iter().map(|m| dist(m)).fold(f32::INFINITY, f32::min);
    hits.iter().filter(|m| dist(m) <= best).map(|m| (m.dataset, m.index)).collect()
}

/// One unbroken run of a line or area dataset: each point with its row.
type Run = Vec<(usize, [f32; 2])>;

/// Bar, line, area and scatter geometry at a canvas width (shared by drawing and hovering).
struct CartesianModel {
    kind: String,
    stacked: bool,
    n: usize,
    data: Vec<Vec<f64>>,
    xs: Vec<f64>,
    x_range: Option<(f64, f64)>,
    lo: f64,
    hi: f64,
    top: f32,
    plot_h: f32,
}

impl CartesianModel {
    fn y_of(&self, v: f64) -> f32 {
        self.top + self.plot_h - ((v - self.lo) / (self.hi - self.lo)) as f32 * self.plot_h
    }

    /// A category's x: bars sit mid-band (`offset: true`); line and area points sit on the grid
    /// from edge to edge (the category scale's `offset: false`, a lone label at the left edge).
    fn category_x(&self, i: usize, w: f32) -> f32 {
        if self.kind == "bar" {
            w / self.n.max(1) as f32 * (i as f32 + 0.5)
        } else if self.n <= 1 {
            0.0
        } else {
            w * i as f32 / (self.n - 1) as f32
        }
    }

    fn bars(&self, w: f32) -> Vec<Placed> {
        let n = self.n;
        let band = w / n.max(1) as f32;
        let datasets = self.data.len().max(1);
        let group = band * CATEGORY_PERCENTAGE;
        let (bar_w, per) = if self.stacked {
            (group * BAR_PERCENTAGE, group)
        } else {
            (group / datasets as f32 * BAR_PERCENTAGE, group / datasets as f32)
        };
        let mut pos = vec![0.0f64; n];
        let mut neg = vec![0.0f64; n];
        let mut out = Vec::new();
        for (d, series) in self.data.iter().enumerate() {
            for (i, v) in series.iter().enumerate() {
                if !v.is_finite() {
                    continue;
                }
                let (base, end) = if self.stacked {
                    let acc = if *v >= 0.0 { &mut pos[i] } else { &mut neg[i] };
                    let base = *acc;
                    *acc += v;
                    (base, *acc)
                } else {
                    (0.0f64.clamp(self.lo, self.hi), *v)
                };
                let center = self.category_x(i, w);
                let x = if self.stacked {
                    center - bar_w / 2.0
                } else {
                    center - group / 2.0 + per * d as f32 + (per - bar_w) / 2.0
                };
                let (y0, y1) = (self.y_of(base), self.y_of(end));
                let (top_y, h) = (y0.min(y1), (y0 - y1).abs());
                if h <= 0.0 {
                    continue;
                }
                let r = BAR_RADIUS.min(bar_w / 2.0).min(h);
                let radii = if end >= base { [r, r, 0.0, 0.0] } else { [0.0, 0.0, r, r] };
                let mark = Mark::Bar { rect: [x, top_y, bar_w, h], radii, tip: [x + bar_w / 2.0, y1] };
                out.push(Placed { dataset: d, index: i, mark });
            }
        }
        out
    }

    fn scatter(&self, w: f32) -> Vec<Placed> {
        let (xlo, xhi) = self.x_range.unwrap_or((0.0, 1.0));
        let span = if xhi > xlo { xhi - xlo } else { 1.0 };
        let mut out = Vec::new();
        for (d, series) in self.data.iter().enumerate() {
            for (i, v) in series.iter().enumerate() {
                if v.is_finite() && self.xs[i].is_finite() {
                    let c = [((self.xs[i] - xlo) / span) as f32 * w, self.y_of(*v)];
                    out.push(Placed { dataset: d, index: i, mark: Mark::Point { c, r: SCATTER_POINT_RADIUS } });
                }
            }
        }
        out
    }

    /// Line and area: each dataset's unbroken runs (`spanGaps: false`) of `(row, point)`,
    /// stacked on the datasets before it when stacked.
    fn runs(&self, w: f32) -> Vec<Vec<Run>> {
        let mut stack_base = vec![0.0f64; self.n];
        let mut out = Vec::new();
        for series in &self.data {
            let mut runs: Vec<Run> = Vec::new();
            let mut gap = true;
            for (i, v) in series.iter().enumerate() {
                let top = if self.stacked && v.is_finite() { stack_base[i] + v } else { *v };
                if !top.is_finite() {
                    gap = true;
                    continue;
                }
                if gap {
                    runs.push(Vec::new());
                    gap = false;
                }
                if let Some(run) = runs.last_mut() {
                    run.push((i, [self.category_x(i, w), self.y_of(top)]));
                }
            }
            if self.stacked {
                for (i, v) in series.iter().enumerate() {
                    if v.is_finite() {
                        stack_base[i] += v;
                    }
                }
            }
            out.push(runs);
        }
        out
    }

    fn marks(&self, w: f32) -> Vec<Placed> {
        match self.kind.as_str() {
            "bar" => self.bars(w),
            "scatter" => self.scatter(w),
            _ => self
                .runs(w)
                .into_iter()
                .enumerate()
                .flat_map(|(d, runs)| {
                    runs.into_iter().flatten().map(move |(index, c)| Placed {
                        dataset: d,
                        index,
                        mark: Mark::Point { c, r: LINE_POINT_RADIUS },
                    })
                })
                .collect(),
        }
    }
}

/// Pie and doughnut geometry at a canvas size: every dataset a ring of row slices from 12 o'clock.
fn radial_marks(data: &[Vec<f64>], donut: bool, [w, h]: [f32; 2]) -> Vec<Placed> {
    let outer = (w.min(h) / 2.0 - 1.0).max(0.0);
    let inner = if donut { outer * 0.5 } else { 0.0 };
    let c = [w / 2.0, h / 2.0];
    let ring_w = (outer - inner) / data.len().max(1) as f32;
    let mut out = Vec::new();
    for (d, series) in data.iter().enumerate() {
        let total: f64 = series.iter().filter(|v| v.is_finite()).map(|v| v.abs()).sum();
        if total <= 0.0 {
            continue;
        }
        let r_out = outer - ring_w * d as f32;
        let r_in = r_out - ring_w;
        let mut start = -std::f32::consts::FRAC_PI_2;
        for (i, v) in series.iter().enumerate() {
            if !v.is_finite() || *v == 0.0 {
                continue;
            }
            let sweep = (v.abs() / total) as f32 * std::f32::consts::TAU;
            out.push(Placed { dataset: d, index: i, mark: Mark::Arc { c, r_in, r_out, start, sweep } });
            start += sweep;
        }
    }
    out
}

/// Chart.js tooltip defaults (`padding`, `caretSize`, `caretPadding`, `cornerRadius`,
/// `titleMarginBottom`, `bodySpacing`, `boxPadding`) and its `rgba(0,0,0,0.8)` background.
const TIP_PADDING: f32 = 6.0;
const TIP_CARET: f32 = 5.0;
const TIP_CARET_PADDING: f32 = 2.0;
const TIP_RADIUS: f32 = 6.0;
const TIP_TITLE_MARGIN: f32 = 6.0;
const TIP_BODY_SPACING: f32 = 2.0;
const TIP_BOX_PADDING: f32 = 1.0;

/// A label's width in Chart.js's 12 px font, estimated as the y axis does.
fn label_width(s: &str, bold: bool) -> f32 {
    s.chars().count() as f32 * CHART_FONT_SIZE * if bold { 0.6 } else { 0.55 }
}

/// One tooltip body line: `"<series>: <value>"` and its colour box.
struct TipLine {
    text: String,
    fill: rune::Color,
    border: rune::Color,
}

/// Chart.js's tooltip at `at` (the average of the hovered marks' `tooltipPosition()`), aligned
/// against a canvas of `size` as `determineAlignment` and `getBackgroundPoint` do: beside the
/// point when there is room above and below, else under or over it, and kept inside the canvas.
fn tooltip(key: &str, title: &str, lines: &[TipLine], at: [f32; 2], size: [f32; 2], theme: &MarkdownTheme) -> El {
    let [cw, ch] = size;
    let body_line_h = CHART_FONT_SIZE.max(CHART_LINE_HEIGHT);
    let box_w = CHART_FONT_SIZE;
    let title_h = if title.is_empty() { 0.0 } else { CHART_LINE_HEIGHT + TIP_TITLE_MARGIN };
    let width = TIP_PADDING * 2.0
        + lines
            .iter()
            .map(|l| label_width(&l.text, false) + box_w + 2.0 + TIP_BOX_PADDING)
            .fold(label_width(title, true), f32::max)
            .ceil();
    let height = TIP_PADDING * 2.0
        + title_h
        + lines.len() as f32 * body_line_h
        + lines.len().saturating_sub(1) as f32 * TIP_BODY_SPACING;
    let caret = TIP_CARET + TIP_CARET_PADDING;

    let y_align = if at[1] < height / 2.0 {
        "top"
    } else if at[1] > ch - height / 2.0 {
        "bottom"
    } else {
        "center"
    };
    let mut x_align = if y_align == "center" {
        if at[0] <= cw / 2.0 { "left" } else { "right" }
    } else if at[0] <= width / 2.0 {
        "left"
    } else if at[0] >= cw - width / 2.0 {
        "right"
    } else {
        "center"
    };
    if (x_align == "left" && at[0] + width + caret > cw) || (x_align == "right" && at[0] - width - caret < 0.0) {
        x_align = "center";
    }
    let mut x = match x_align {
        "right" => at[0] - width,
        "center" => at[0] - width / 2.0,
        _ => at[0],
    };
    let y = match y_align {
        "top" => at[1] + caret,
        "bottom" => at[1] - height - caret,
        _ => at[1] - height / 2.0,
    };
    if y_align == "center" {
        x += if x_align == "left" {
            caret
        } else if x_align == "right" {
            -caret
        } else {
            0.0
        };
    } else if x_align == "left" {
        x -= TIP_RADIUS + TIP_CARET;
    } else if x_align == "right" {
        x += TIP_RADIUS + TIP_CARET;
    }
    let x = x.clamp(0.0, (cw - width).max(0.0));
    let y = y.clamp(0.0, (ch - height).max(0.0));

    // The caret (`getCaretPosition`), in the tooltip's own points.
    let caret_pts: Vec<[f32; 2]> = if y_align == "center" {
        let y2 = height / 2.0;
        if x_align == "left" {
            vec![[0.0, y2 + TIP_CARET], [-TIP_CARET, y2], [0.0, y2 - TIP_CARET]]
        } else {
            vec![[width, y2 - TIP_CARET], [width + TIP_CARET, y2], [width, y2 + TIP_CARET]]
        }
    } else {
        let x2 = match x_align {
            "left" => TIP_RADIUS + TIP_CARET,
            "right" => width - TIP_RADIUS - TIP_CARET,
            _ => at[0] - x,
        };
        if y_align == "top" {
            vec![[x2 - TIP_CARET, 0.0], [x2, -TIP_CARET], [x2 + TIP_CARET, 0.0]]
        } else {
            vec![[x2 + TIP_CARET, height], [x2, height + TIP_CARET], [x2 - TIP_CARET, height]]
        }
    };
    let background = rune::Color::BLACK.alpha(0.8);
    let pad = TIP_CARET;
    let chrome = canvas_with(move |_, _| {
        let shifted: Vec<[f32; 2]> = caret_pts.iter().map(|p| [p[0] + pad, p[1] + pad]).collect();
        Shape::new()
            .rounded_rect_corners([pad, pad, width, height], [TIP_RADIUS; 4], background)
            .fill_path(&Path::new().polygon(shifted).close(), background)
    })
    .absolute(0.0, 0.0)
    .w(width + pad * 2.0)
    .h(height + pad * 2.0);

    let body_font = font(theme);
    let title_font = TextStyle { size: CHART_FONT_SIZE, line_height: CHART_LINE_HEIGHT, ..theme.ty.small_strong };
    let mut tip = el()
        .key(format!("{key}-tooltip"))
        .absolute(x - pad, y - pad)
        .w(width + pad * 2.0)
        .h(height + pad * 2.0)
        .a11y_hidden()
        .child(chrome);
    let left = pad + TIP_PADDING;
    let mut line_y = pad + TIP_PADDING;
    if !title.is_empty() {
        tip = tip.child(
            text(title.to_owned())
                .key(format!("{key}-tooltip-title"))
                .font(title_font)
                .color(rune::Color::WHITE)
                .nowrap()
                .absolute(left, line_y),
        );
        line_y += title_h;
    }
    for (i, line) in lines.iter().enumerate() {
        let (fill, border) = (line.fill, line.border);
        let swatch = canvas_with(move |[w, h], _| {
            let pts = vec![[0.5, 0.5], [w - 0.5, 0.5], [w - 0.5, h - 0.5], [0.5, h - 0.5], [0.5, 0.5]];
            Shape::new()
                .rect([0.0, 0.0, w, h], rune::Color::WHITE)
                .stroke(pts, 1.0, border)
                .rect([1.0, 1.0, w - 2.0, h - 2.0], fill)
        })
        .w(box_w)
        .h(box_w);
        tip = tip.child(
            row()
                .key(format!("{key}-tooltip-{i}"))
                .absolute(left, line_y)
                .h(body_line_h)
                .items_center()
                .gap(2.0 + TIP_BOX_PADDING)
                .child(swatch)
                .child(text(line.text.clone()).font(body_font).color(rune::Color::WHITE).nowrap()),
        );
        line_y += body_line_h + TIP_BODY_SPACING;
    }
    tip
}

/// The hovered marks' tooltip, when `hover` is this chart's.
fn hover_tooltip(
    spec: &ChartSpec<'_>,
    hover: Option<&ChartHover>,
    marks: impl Fn([f32; 2]) -> Vec<Placed>,
    colors: impl Fn(usize, usize) -> (rune::Color, rune::Color),
    theme: &MarkdownTheme,
) -> Option<El> {
    let hover = hover.filter(|h| h.key == spec.key && !h.items.is_empty())?;
    let placed = marks(hover.size);
    let found: Vec<&Placed> =
        hover.items.iter().filter_map(|(d, i)| placed.iter().find(|m| m.dataset == *d && m.index == *i)).collect();
    if found.is_empty() {
        return None;
    }
    let at = found.iter().map(|m| m.mark.anchor()).fold([0.0, 0.0], |a, b| [a[0] + b[0], a[1] + b[1]]);
    let at = [at[0] / found.len() as f32, at[1] / found.len() as f32];
    let first = found[0];
    let title = spec.rows.get(first.index).map(|r| as_string(r.get(spec.x_key))).unwrap_or_default();
    let lines: Vec<TipLine> = found
        .iter()
        .map(|m| {
            let (series_key, series_label) = spec.series.get(m.dataset).cloned().unwrap_or_default();
            let value = spec.rows.get(m.index).and_then(|r| r.get(&series_key));
            let (fill, border) = colors(m.dataset, m.index);
            TipLine { text: format!("{series_label}: {}", format_cell(value, spec.format)), fill, border }
        })
        .collect();
    Some(tooltip(spec.key, &title, &lines, at, hover.size, theme))
}

/// Chart.js's hover on a canvas: the marks under the pointer become `chart_hover` (leaving the
/// canvas, or moving off every mark, hides the tooltip).
fn hover_canvas<H: TranscriptHost + 'static>(
    canvas: El,
    key: &str,
    marks: impl Fn([f32; 2]) -> Vec<Placed> + 'static,
    every: bool,
) -> El {
    let (moved, left) = (key.to_owned(), key.to_owned());
    canvas
        .on_pointer_move_local(move |h: &mut H, p, _tx| {
            let items = pick(&marks([p.w, p.h]), p.x, p.y, every);
            let ui = h.transcript_ui_mut();
            let next = (!items.is_empty()).then(|| ChartHover { key: moved.clone(), items, size: [p.w, p.h] });
            let mine = ui.chart_hover.as_ref().is_some_and(|c| c.key == moved);
            if (next.is_some() || mine) && ui.chart_hover != next {
                ui.chart_hover = next;
            }
        })
        .on_hover_change(move |h: &mut H, inside, _tx| {
            let ui = h.transcript_ui_mut();
            if !inside && ui.chart_hover.as_ref().is_some_and(|c| c.key == left) {
                ui.chart_hover = None;
            }
        })
}

/// Bar, line, area and scatter: y tick labels, the plot canvas, and x labels below.
fn cartesian<H: TranscriptHost + 'static>(
    spec: &ChartSpec<'_>,
    body_h: f32,
    theme: &MarkdownTheme,
    canvas_label: String,
    hover: Option<&ChartHover>,
) -> El {
    let p = theme.pal;
    let f = font(theme);
    let x_labels_h = CHART_LINE_HEIGHT + TICK_PADDING * 2.0;
    let canvas_h = (body_h - x_labels_h).max(1.0);
    // Half a tick label above the top grid line and below the bottom one.
    let pad = CHART_LINE_HEIGHT / 2.0;
    let plot_h = (canvas_h - pad * 2.0).max(1.0);
    let data = values(spec);
    let (min, max) = value_range(spec, &data);
    let ticks = nice_ticks(min, max, max_ticks_for(plot_h));
    let (lo, hi) = (ticks[0], ticks[ticks.len() - 1]);
    let y_labels: Vec<String> = ticks.iter().map(|t| tick_label(*t, spec.format)).collect();
    let label_w = y_labels.iter().map(|l| label_width(l, false)).fold(0.0, f32::max).ceil();
    let y_axis_w = label_w + TICK_PADDING * 2.0;

    let mut y_axis = el().key(format!("{}-y", spec.key)).w(y_axis_w).h(canvas_h).a11y_hidden();
    for (i, label) in y_labels.iter().enumerate() {
        let y = pad + plot_h * (1.0 - i as f32 / (ticks.len() - 1).max(1) as f32);
        y_axis = y_axis.child(
            row()
                .key(format!("{}-y-{i}", spec.key))
                .absolute(0.0, y - CHART_LINE_HEIGHT / 2.0)
                .w(label_w + TICK_PADDING)
                .h(CHART_LINE_HEIGHT)
                .justify_end()
                .child(text(label.clone()).font(f).color(p.text2).nowrap()),
        );
    }

    let scatter = spec.kind == "scatter";
    let on_grid = matches!(spec.kind, "line" | "area");
    let n = spec.rows.len();
    let x_label = |i: usize| as_string(spec.rows[i].get(spec.x_key));
    // Line and area labels sit under their points, so the plot keeps room for half of the first
    // label (beyond the y axis) and half of the last (the x scale's `paddingLeft`/`paddingRight`).
    let (inset_l, inset_r) = if on_grid && n > 0 {
        let first = label_width(&x_label(0), false).ceil();
        let last = label_width(&x_label(n - 1), false).ceil();
        ((first / 2.0 - y_axis_w).max(LINE_POINT_RADIUS + 3.0), if n > 1 { last / 2.0 } else { 0.0 })
    } else {
        (0.0, 0.0)
    };
    let x_axis = if scatter {
        let xs: Vec<f64> =
            spec.rows.iter().map(|r| as_number(r.get(spec.x_key), f64::NAN)).filter(|v| v.is_finite()).collect();
        let (xmin, xmax) = xs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
        let x_ticks = nice_ticks(xmin, xmax, MAX_TICKS);
        let mut r = row().key(format!("{}-x", spec.key)).w_full().h(x_labels_h).items_center().justify_between();
        for (i, t) in x_ticks.iter().enumerate() {
            r = r.child(text(tick_label(*t, spec.format)).key(format!("{}-x-{i}", spec.key)).font(f).color(p.text2));
        }
        (r, Some((x_ticks[0], x_ticks[x_ticks.len() - 1])))
    } else if on_grid {
        // Each label centred on its grid point: zero-width anchors spread edge to edge.
        let mut r = row().key(format!("{}-x", spec.key)).w_full().h(x_labels_h);
        for i in 0..n {
            if i > 0 {
                r = r.child(el().grow(1.0).h(x_labels_h));
            }
            let label = x_label(i);
            let w = label_width(&label, false).ceil();
            r = r.child(
                el().w(0.0).h(x_labels_h).child(
                    row()
                        .key(format!("{}-x-{i}", spec.key))
                        .absolute(-w / 2.0, 0.0)
                        .w(w)
                        .h(x_labels_h)
                        .items_center()
                        .justify_center()
                        .child(text(label).font(f).color(p.text2).nowrap()),
                ),
            );
        }
        (r, None)
    } else {
        let mut r = row().key(format!("{}-x", spec.key)).w_full().h(x_labels_h).items_center();
        for i in 0..n {
            r = r.child(
                row()
                    .key(format!("{}-x-{i}", spec.key))
                    .w_frac(1.0 / n.max(1) as f32)
                    .min_w(0.0)
                    .justify_center()
                    .child(text(x_label(i)).font(f).color(p.text2).truncate()),
            );
        }
        (r, None)
    };
    let (x_row, x_range) = x_axis;

    let model = Rc::new(CartesianModel {
        kind: spec.kind.to_owned(),
        stacked: spec.stacked,
        n,
        data,
        xs: spec.rows.iter().map(|r| as_number(r.get(spec.x_key), f64::NAN)).collect(),
        x_range,
        lo,
        hi,
        top: pad,
        plot_h,
    });
    let colors: Vec<rune::Color> = (0..spec.series.len()).map(|i| chart_color(i, &p)).collect();
    let (grid, tick_count) = (p.separator, ticks.len());
    let draw = model.clone();
    let draw_colors = colors.clone();
    let canvas = canvas_with(move |[w, _h], _scale| {
        let m = &draw;
        let colors = &draw_colors;
        let (top, bottom) = (m.top, m.top + m.plot_h);
        let mut s = Shape::new();
        for i in 0..tick_count {
            let y = (top + m.plot_h * (i as f32 / (tick_count - 1).max(1) as f32)).round() + 0.5;
            s = s.line([0.0, y], [w, y], 1.0, LineCap::Butt, grid);
        }
        match m.kind.as_str() {
            "bar" => {
                for placed in m.bars(w) {
                    if let Mark::Bar { rect, radii, .. } = placed.mark {
                        s = s.rounded_rect_corners(rect, radii, colors[placed.dataset]);
                    }
                }
            }
            "scatter" => {
                for placed in m.scatter(w) {
                    if let Mark::Point { c, r } = placed.mark {
                        let dot = circle(c, r);
                        s = s.fill_path(&dot, colors[placed.dataset]).stroke_path(
                            &dot,
                            1.0,
                            LineCap::Butt,
                            rune::Color::BLACK.alpha(0.1),
                        );
                    }
                }
            }
            _ => {
                // line and area: one spline per unbroken run (`spanGaps: false`).
                let area = m.kind == "area";
                for (d, runs) in m.runs(w).into_iter().enumerate() {
                    let color = colors[d];
                    for run in runs.iter().filter(|r| !r.is_empty()) {
                        let points: Vec<[f32; 2]> = run.iter().map(|(_, pt)| *pt).collect();
                        let line = curve(&points, top, bottom);
                        if area {
                            let base_y = m.y_of(0.0f64.clamp(m.lo, m.hi));
                            let last = points[points.len() - 1];
                            let fill = line.clone().line_to([last[0], base_y]).line_to([points[0][0], base_y]).close();
                            s = s.fill_path(&fill, with_alpha(color, 0.2));
                        }
                        if points.len() > 1 {
                            s = s.stroke_path(&line, LINE_WIDTH, LineCap::Butt, color);
                        }
                        let point_fill = if area { with_alpha(color, 0.2) } else { color };
                        for pt in &points {
                            let dot = circle(*pt, LINE_POINT_RADIUS);
                            s = s.fill_path(&dot, point_fill).stroke_path(&dot, 1.0, LineCap::Butt, color);
                        }
                    }
                }
            }
        }
        s
    })
    .key(format!("{}-canvas", spec.key))
    .role("img")
    .label(canvas_label)
    .w_full()
    .h(canvas_h);
    let hit = model.clone();
    let canvas = hover_canvas::<H>(canvas, spec.key, move |[w, _]| hit.marks(w), scatter);

    let kind = spec.kind;
    let tip = hover_tooltip(
        spec,
        hover,
        |[w, _]| model.marks(w),
        |d, _| {
            let c = colors.get(d).copied().unwrap_or(p.text2);
            (if kind == "area" { with_alpha(c, 0.2) } else { c }, c)
        },
        theme,
    );
    let mut plot_area = el().key(format!("{}-plot-area", spec.key)).w_full().h(canvas_h).child(canvas);
    if let Some(tip) = tip {
        plot_area = plot_area.child(tip);
    }

    row()
        .key(format!("{}-plot", spec.key))
        .w_full()
        .h(body_h)
        .min_w(0.0)
        .child(y_axis)
        .child(col().grow(1.0).min_w(0.0).h(body_h).pl(inset_l).pr(inset_r).child(plot_area).child(x_row.a11y_hidden()))
}

/// Pie and doughnut: every dataset a ring of row slices in the row colours, bordered in the
/// popover surface.
fn radial_canvas<H: TranscriptHost + 'static>(
    spec: &ChartSpec<'_>,
    body_h: f32,
    theme: &MarkdownTheme,
    canvas_label: String,
    hover: Option<&ChartHover>,
) -> El {
    let p = theme.pal;
    let data = Rc::new(values(spec));
    let colors: Vec<rune::Color> = (0..spec.rows.len()).map(|i| chart_color(i, &p)).collect();
    let border = p.popover;
    let donut = spec.kind == "donut";
    let (draw, draw_colors) = (data.clone(), colors.clone());
    let canvas = canvas_with(move |size, _| {
        let mut s = Shape::new();
        for placed in radial_marks(&draw, donut, size) {
            let Mark::Arc { c, r_in, r_out, start, sweep } = placed.mark else { continue };
            let steps = ((sweep / std::f32::consts::TAU) * 96.0).ceil().max(2.0) as usize;
            let at = |r: f32, a: f32| [c[0] + r * a.cos(), c[1] + r * a.sin()];
            let mut pts: Vec<[f32; 2]> =
                (0..=steps).map(|k| at(r_out, start + sweep * k as f32 / steps as f32)).collect();
            if r_in > 0.0 {
                pts.extend((0..=steps).rev().map(|k| at(r_in, start + sweep * k as f32 / steps as f32)));
            } else {
                pts.push(c);
            }
            let slice = Path::new().polygon(pts).close();
            s = s.fill_path(&slice, draw_colors[placed.index]).stroke_path(&slice, 2.0, LineCap::Butt, border);
        }
        s
    })
    .key(format!("{}-canvas", spec.key))
    .role("img")
    .label(canvas_label)
    .w_full()
    .h(body_h);
    let hit = data.clone();
    let canvas = hover_canvas::<H>(canvas, spec.key, move |size| radial_marks(&hit, donut, size), false);
    let tip = hover_tooltip(
        spec,
        hover,
        |size| radial_marks(&data, donut, size),
        |_, i| (colors.get(i).copied().unwrap_or(p.text2), border),
        theme,
    );
    let mut plot_area = el().key(format!("{}-plot-area", spec.key)).w_full().h(body_h).child(canvas);
    if let Some(tip) = tip {
        plot_area = plot_area.child(tip);
    }
    plot_area
}

/// `sr-only`: absolutely placed, 1 px, clipped: read by assistive tech, never seen.
fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// The chart's screen-reader table: caption, x and series headers, one row per data row.
fn sr_table(spec: &ChartSpec<'_>, theme: &MarkdownTheme) -> El {
    let p = theme.pal;
    let t = theme.ty;
    let caption = if spec.label.is_empty() { "Chart data".to_owned() } else { spec.label.to_owned() };
    let key = format!("{}-table", spec.key);
    let mut table = col()
        .key(key.clone())
        .role("table")
        .label(caption.clone())
        .child(text(caption).key(format!("{key}-caption")).font(t.small).color(p.text2).nowrap());
    let mut header = row()
        .key(format!("{key}-head"))
        .role("row")
        .child(text(spec.x_key.to_owned()).key(format!("{key}-head-x")).role("columnheader").font(t.small).nowrap());
    for (j, (_, label)) in spec.series.iter().enumerate() {
        header = header
            .child(text(label.clone()).key(format!("{key}-head-{j}")).role("columnheader").font(t.small).nowrap());
    }
    table = table.child(header);
    for (i, r) in spec.rows.iter().enumerate() {
        let mut line = row().key(format!("{key}-row-{i}")).role("row").child(
            text(as_string(r.get(spec.x_key))).key(format!("{key}-row-{i}-x")).role("rowheader").font(t.small).nowrap(),
        );
        for (j, (k, _)) in spec.series.iter().enumerate() {
            line = line.child(
                text(format_cell(r.get(k), spec.format))
                    .key(format!("{key}-row-{i}-{j}"))
                    .role("cell")
                    .font(t.small)
                    .nowrap(),
            );
        }
        table = table.child(line);
    }
    sr_only(table)
}

/// `AidenUiSparkline`: a 2 px `--chart-1` polyline over a 100 × 100 box stretched to its size.
pub(crate) fn sparkline(key: &str, numbers: &[f64], height: f64, label: &str, p: &Pal) -> Option<El> {
    if numbers.len() < 2 {
        return None;
    }
    let min = numbers.iter().copied().fold(f64::INFINITY, f64::min);
    let max = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = if max - min == 0.0 { 1.0 } else { max - min };
    let unit: Vec<[f32; 2]> = numbers
        .iter()
        .enumerate()
        .map(|(i, v)| [i as f32 / (numbers.len() - 1) as f32, (1.0 - (v - min) / span) as f32])
        .collect();
    let joined = numbers.iter().map(|n| crate::visuals::js_number(*n)).collect::<Vec<_>>().join(", ");
    let name = if label.is_empty() { joined } else { format!("{label}: {joined}") };
    let color = chart_color(0, p);
    // `max-w-48`: 12 rem.
    const MAX_W: f32 = 192.0;
    Some(
        canvas_with(move |[w, h], _| {
            let pts: Vec<[f32; 2]> = unit.iter().map(|[x, y]| [x * w, y * h]).collect();
            Shape::new().stroke(pts, 2.0, color)
        })
        .key(key.to_owned())
        .role("img")
        .label(name)
        .w_full()
        .max_w(MAX_W)
        .h(height.clamp(16.0, 120.0) as f32),
    )
}

/// `AidenUiHeatmap`: a grid of square cells in `--chart-1` at `0.2 + level × 0.8` opacity (or
/// the control surface for empty cells), 3 px apart, and its screen-reader table.
pub(crate) fn heatmap(
    key: &str,
    cells: &[serde_json::Value],
    (x, y, value): (&str, &str, &str),
    label: &str,
    theme: &MarkdownTheme,
) -> El {
    let p = theme.pal;
    let t = theme.ty;
    let mut xs: Vec<String> = Vec::new();
    let mut ys: Vec<String> = Vec::new();
    let mut lookup: std::collections::HashMap<(String, String), f64> = std::collections::HashMap::new();
    let mut max = 0.0f64;
    for cell in cells {
        let (cx, cy) = (as_string(cell.get(x)), as_string(cell.get(y)));
        let amount = as_number(cell.get(value), 0.0);
        max = max.max(amount);
        if !xs.contains(&cx) {
            xs.push(cx.clone());
        }
        if !ys.contains(&cy) {
            ys.push(cy.clone());
        }
        lookup.insert((cx, cy), amount);
    }
    xs.truncate(60);
    ys.truncate(30);
    let (cols, rows) = (xs.len().max(1), ys.len());
    let accent = chart_color(0, &p);
    let empty = p.control;
    let fills: Vec<rune::Color> = ys
        .iter()
        .flat_map(|ry| xs.iter().map(move |cx| (cx, ry)))
        .map(|(cx, ry)| {
            let amount = lookup.get(&(cx.clone(), ry.clone())).copied().unwrap_or(0.0);
            let level = if max > 0.0 { amount / max } else { 0.0 };
            if level > 0.0 { accent.alpha((0.2 + level * 0.8) as f32) } else { empty }
        })
        .collect();
    // Square cells 3 px apart, as many columns as distinct x values.
    let gap = 3.0;
    let ratio = if rows == 0 { 1.0 } else { cols as f32 / rows as f32 };
    let grid = canvas_with(move |[w, h], _| {
        let mut s = Shape::new();
        if rows == 0 {
            return s;
        }
        let cw = ((w - gap * (cols - 1) as f32) / cols as f32).max(0.0);
        let ch = ((h - gap * (rows - 1) as f32) / rows as f32).max(0.0);
        for (i, fill) in fills.iter().enumerate() {
            let (r, c) = (i / cols, i % cols);
            s = s.rounded_rect([c as f32 * (cw + gap), r as f32 * (ch + gap), cw, ch], 2.0, *fill);
        }
        s
    })
    .key(format!("{key}-grid"))
    .role("img")
    .label(if label.is_empty() { "Heatmap".to_owned() } else { label.to_owned() })
    .w_full()
    .min_w(0.0)
    .aspect_ratio(ratio);
    let caption = if label.is_empty() { "Heatmap data".to_owned() } else { label.to_owned() };
    let mut table = col()
        .key(format!("{key}-table"))
        .role("table")
        .label(caption.clone())
        .child(text(caption).key(format!("{key}-table-caption")).font(t.small).color(p.text2).nowrap());
    for (i, cell) in cells.iter().enumerate() {
        table = table.child(
            row()
                .key(format!("{key}-table-row-{i}"))
                .role("row")
                .child(
                    text(format!("{} {}", as_string(cell.get(y)), as_string(cell.get(x))))
                        .key(format!("{key}-table-row-{i}-head"))
                        .role("rowheader")
                        .font(t.small)
                        .nowrap(),
                )
                .child(
                    text(as_string(cell.get(value)))
                        .key(format!("{key}-table-row-{i}-value"))
                        .role("cell")
                        .font(t.small)
                        .nowrap(),
                ),
        );
    }
    col().key(key.to_owned()).w_full().min_w(0.0).child(grid).child(sr_only(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_ticks_match_chart_js_for_bar_ranges() {
        assert_eq!(nice_ticks(0.0, 3100.0, 11), vec![0.0, 500.0, 1000.0, 1500.0, 2000.0, 2500.0, 3000.0, 3500.0]);
        assert_eq!(nice_ticks(0.0, 0.35, 11), vec![0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35]);
        assert_eq!(nice_ticks(5.0, 5.0, 11), vec![4.0, 4.2, 4.4, 4.6, 4.8, 5.0, 5.2, 5.4, 5.6, 5.8, 6.0]);
    }
}
