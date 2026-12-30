//! `ContextBreakdown` (`renderer/components/context-breakdown.tsx`) and `ContextTiles`
//! (`renderer/components/context-tiles.tsx`): 100-tile visual over the model's context window,
//! category bars largest-first, response reserve, free space, deferred MCP tools (foldable by
//! server), prompt cache countdown, and compaction status pill.

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextPressureSource, DeferredContextCategory, PromptCacheWindow, context_pressure_percent,
    format_context_token_count,
};
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_theme::statics::Cascade;
use aiden_ui::ShapeExt as _;
use aiden_ui::pal::{CLEAR, Tone, to_color};
use aiden_ui::{Pal, Type};
use rune::{Color, El, Shape, Span, TextStyle, canvas_with, col, el, icon, row, text};

use crate::format::{COMPACTED_NEW_CHAT_HINT, CONTEXT_WINDOW_TOO_SMALL_NOTE, NEW_CHAT_HINT, context_percent_label};

/// `CONTEXT_TILE_COUNT`: 100 tiles, each 1% of the model's context window.
pub const CONTEXT_TILE_COUNT: usize = 100;

/// One used category segment (`ContextSegment`).
#[derive(Debug, Clone, PartialEq)]
pub struct ContextSegment {
    pub key: String,
    pub label: String,
    pub tokens: f64,
    pub color: Color,
}

fn category_label(id: &str) -> &'static str {
    match id {
        "system-prompt" => "System prompt",
        "builtin-tools" => "Built-in tools",
        "mcp-tools" => "MCP tools",
        "skills" => "Skills",
        "memory" => "Memory",
        "project-instructions" => "Project instructions",
        "mcp-instructions" => "MCP server instructions",
        "bot-instructions" => "Bot instructions",
        _ => "System prompt & tools",
    }
}

pub(super) fn chart_color(slot: u8, p: &Pal) -> Color {
    let scheme = if p.dark { Scheme::Dark } else { Scheme::Light };
    let token = match slot {
        1 => "--chart-1",
        2 => "--chart-2",
        3 => "--chart-3",
        4 => "--chart-4",
        5 => "--chart-5",
        6 => "--chart-6",
        7 => "--chart-7",
        _ => "--chart-8",
    };
    Cascade::fallback(scheme).color(token).map_or(CLEAR, to_color)
}

fn category_color(id: &str, p: &Pal) -> Color {
    match id {
        "builtin-tools" => chart_color(2, p),
        "system-prompt" => chart_color(3, p),
        "mcp-tools" => chart_color(4, p),
        "skills" => chart_color(5, p),
        "memory" => chart_color(6, p),
        "project-instructions" | "bot-instructions" => chart_color(7, p),
        "mcp-instructions" => chart_color(8, p),
        _ => chart_color(2, p),
    }
}

/// Used context by category, largest first; zero-token categories are dropped (`contextSegments`).
pub fn context_segments(pressure: &ChatContextPressure, p: &Pal) -> Vec<ContextSegment> {
    let mut segments: Vec<ContextSegment> = Vec::new();
    if pressure.message_tokens > 0.0 {
        segments.push(ContextSegment {
            key: "messages".to_owned(),
            label: "Messages".to_owned(),
            tokens: pressure.message_tokens,
            color: chart_color(1, p),
        });
    }
    if let Some(breakdown) = &pressure.breakdown {
        for cat in &breakdown.categories {
            if cat.tokens > 0.0 {
                segments.push(ContextSegment {
                    key: cat.id.clone(),
                    label: category_label(&cat.id).to_owned(),
                    tokens: cat.tokens,
                    color: category_color(&cat.id, p),
                });
            }
        }
    } else if pressure.static_tokens > 0.0 {
        segments.push(ContextSegment {
            key: "static".to_owned(),
            label: "System prompt & tools".to_owned(),
            tokens: pressure.static_tokens,
            color: chart_color(2, p),
        });
    }
    let excess = (pressure.context_tokens - pressure.message_tokens - pressure.static_tokens).max(0.0);
    if excess > 0.0 {
        let mut faded = chart_color(1, p);
        faded.a *= 0.4;
        segments.push(ContextSegment {
            key: "unitemized".to_owned(),
            label: "Not itemized".to_owned(),
            tokens: excess,
            color: faded,
        });
    }
    segments.sort_by(|a, b| b.tokens.total_cmp(&a.tokens));
    segments
}

/// `freeContextTokens`.
pub fn free_context_tokens(pressure: &ChatContextPressure) -> f64 {
    (pressure.input_budget_tokens - pressure.context_tokens).max(0.0)
}

/// One tile in the 100-tile grid (`ContextTile`).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextTile {
    Used(ContextSegment),
    Free,
    Reserved,
}

impl ContextTile {
    /// Tile kind string (`"used"`, `"free"`, `"reserved"`).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Used(_) => "used",
            Self::Free => "free",
            Self::Reserved => "reserved",
        }
    }

    /// Title tooltip (`segment.label`, `"Reserved for response"`, or `None`).
    pub fn title(&self) -> Option<&str> {
        match self {
            Self::Used(seg) => Some(seg.label.as_str()),
            Self::Reserved => Some("Reserved for response"),
            Self::Free => None,
        }
    }
}

/// `Math.round` (halves toward +∞).
fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// `contextTiles`: 100 tiles: used tiles per category (largest remainder), then free, then reserve.
pub fn context_tiles(pressure: &ChatContextPressure, p: &Pal) -> Vec<ContextTile> {
    let window = pressure.context_window;
    if window <= 0.0 {
        return vec![ContextTile::Free; CONTEXT_TILE_COUNT];
    }
    let segments = context_segments(pressure, p);
    let used_tokens: f64 = segments.iter().map(|s| s.tokens).sum();
    let share = |tokens: f64| (tokens / window) * CONTEXT_TILE_COUNT as f64;
    let used_tiles: usize =
        if used_tokens > 0.0 { (js_round(share(used_tokens)).max(1.0) as usize).min(CONTEXT_TILE_COUNT) } else { 0 };
    let reserved_tiles: usize = if pressure.reserved_tokens > 0.0 {
        (js_round(share(pressure.reserved_tokens)).max(1.0) as usize).min(CONTEXT_TILE_COUNT - used_tiles)
    } else {
        0
    };

    let mut tiles = Vec::with_capacity(CONTEXT_TILE_COUNT);
    if used_tiles > 0 && used_tokens > 0.0 && !segments.is_empty() {
        let exact: Vec<f64> = segments.iter().map(|s| (s.tokens / used_tokens) * used_tiles as f64).collect();
        let mut counts: Vec<usize> = exact.iter().map(|v| v.floor() as usize).collect();
        let mut order: Vec<(usize, f64)> = exact.iter().enumerate().map(|(i, v)| (i, v - v.floor())).collect();
        order.sort_by(|a, b| b.1.total_cmp(&a.1));
        let sum: usize = counts.iter().sum();
        let mut left = used_tiles.saturating_sub(sum);
        let mut idx = 0;
        while left > 0 {
            counts[order[idx % order.len()].0] += 1;
            left -= 1;
            idx += 1;
        }
        for (segment, count) in segments.iter().zip(counts) {
            for _ in 0..count {
                tiles.push(ContextTile::Used(segment.clone()));
            }
        }
    }
    while tiles.len() < CONTEXT_TILE_COUNT - reserved_tiles {
        tiles.push(ContextTile::Free);
    }
    while tiles.len() < CONTEXT_TILE_COUNT {
        tiles.push(ContextTile::Reserved);
    }
    tiles
}

/// `contextTilesLabel`: `"Messages 46.3K, …, Free space 818.2K, Reserved for response 66.4K"`.
pub fn context_tiles_label(pressure: &ChatContextPressure, p: &Pal) -> String {
    let mut parts: Vec<String> = context_segments(pressure, p)
        .into_iter()
        .map(|s| format!("{} {}", s.label, format_context_token_count(s.tokens)))
        .collect();
    parts.push(format!("Free space {}", format_context_token_count(free_context_tokens(pressure))));
    parts.push(format!("Reserved for response {}", format_context_token_count(pressure.reserved_tokens)));
    parts.join(", ")
}

/// `percentOfWindowLabel`: share of the window with one decimal; nonzero never reads as `0.0%`.
pub fn percent_of_window_label(tokens: f64, context_window: f64) -> String {
    if context_window <= 0.0 {
        return "—".to_owned();
    }
    let percent = (tokens / context_window) * 100.0;
    if tokens > 0.0 && percent < 0.05 { "<0.1%".to_owned() } else { format!("{percent:.1}%") }
}

/// `ContextPips` lit count: one per 10% of usable context, at least 1 once anything is used.
pub fn context_pips_lit(percent: f64, used: bool) -> usize {
    if used { (js_round(percent / 10.0) as usize).clamp(1, 10) } else { 0 }
}

/// `contextWindowTooSmall`.
pub fn context_window_too_small(pressure: &ChatContextPressure) -> bool {
    pressure.static_tokens > pressure.input_budget_tokens
}

/// `contextApproaching`.
pub fn context_approaching(pressure: &ChatContextPressure, compacting: bool) -> bool {
    compacting || pressure.should_compact || pressure.percent_of_usable_input >= 80.0
}

fn plural_messages(count: u64) -> String {
    format!("{count} earlier {}", if count == 1 { "message" } else { "messages" })
}

/// `compactionNote`.
pub fn compaction_note(pressure: &ChatContextPressure, approaching: bool, compacting: bool) -> String {
    if compacting {
        return "Compacting context…".to_owned();
    }
    if context_window_too_small(pressure) {
        return CONTEXT_WINDOW_TOO_SMALL_NOTE.to_owned();
    }
    if pressure.should_compact {
        return "Aiden will compact context before the next request.".to_owned();
    }
    let count = pressure.compressible_history_messages.max(0.0).round() as u64;
    let compacted = pressure.compacted == Some(true);
    if approaching {
        let mut note = "Approaching the limit.".to_owned();
        if count > 0 {
            note.push_str(&format!(" {} can be compacted.", plural_messages(count)));
        }
        if compacted {
            note.push_str(&format!(" {NEW_CHAT_HINT}"));
        }
        return note;
    }
    if compacted {
        return COMPACTED_NEW_CHAT_HINT.to_owned();
    }
    if count == 0 {
        return "Healthy. No earlier messages to compact yet.".to_owned();
    }
    format!("Healthy. {} could be compacted later.", plural_messages(count))
}

fn cache_time_left(ms: f64) -> String {
    let total_seconds = (ms / 1000.0).ceil() as u64;
    let seconds = total_seconds % 60;
    if total_seconds < 3600 {
        format!("{}:{seconds:02}", total_seconds / 60)
    } else {
        format!("{}:{:02}:{seconds:02}", total_seconds / 3600, (total_seconds / 60) % 60)
    }
}

fn cache_lifetime(ms: f64) -> String {
    let minutes = (js_round(ms / 60_000.0) as u64).max(1);
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h", js_round(minutes as f64 / 60.0) as u64) }
}

/// `PromptCacheTimer` lifecycle controller: tracks whether the 1s interval is active, pauses when
/// inactive or hidden, and catches up immediately on resume.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptCacheTimerState {
    pub active: bool,
    pub document_visible: bool,
    pub interval_running: bool,
    pub clock_ms: f64,
}

impl PromptCacheTimerState {
    pub fn new(now_ms: f64, active: bool) -> Self {
        Self { active, document_visible: true, interval_running: false, clock_ms: now_ms }
    }

    /// Reconciles the 1s timer against `active`, `document_visible`, `cache`, and current `now_ms`.
    pub fn sync(&mut self, cache: &PromptCacheWindow, now_ms: f64) {
        let expires_at = cache.last_request_at + cache.ttl_ms;
        let should_run = self.active && self.document_visible;
        if !should_run {
            self.interval_running = false;
            return;
        }
        self.clock_ms = now_ms;
        self.interval_running = expires_at > now_ms;
    }

    /// Advances one 1s tick when running.
    pub fn tick(&mut self, cache: &PromptCacheWindow, now_ms: f64) {
        if !self.interval_running {
            return;
        }
        self.clock_ms = now_ms;
        if now_ms >= cache.last_request_at + cache.ttl_ms {
            self.interval_running = false;
        }
    }

    /// Updates `active` and reconciles immediately.
    pub fn set_active(&mut self, active: bool, cache: &PromptCacheWindow, now_ms: f64) {
        self.active = active;
        self.sync(cache, now_ms);
    }

    /// Updates `document_visible` and reconciles immediately.
    pub fn set_visible(&mut self, visible: bool, cache: &PromptCacheWindow, now_ms: f64) {
        self.document_visible = visible;
        self.sync(cache, now_ms);
    }

    /// Stops the timer on unmount.
    pub fn unmount(&mut self) {
        self.interval_running = false;
    }
}

/// Layout density of [`context_breakdown_view`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextBreakdownLayout {
    Card,
    Panel,
}

/// A 4-point track with `share` (0 to 1) of its width filled.
fn share_bar(share: f32, fill: Color, p: &Pal) -> El {
    let share = share.clamp(0.0, 1.0);
    let mut track = row().w_full().h(4.0).radius(RADII.pill).fill(p.control);
    if share > 0.0 {
        track = track.child(el().h(4.0).w(0.0).grow(share).radius(RADII.pill).fill(fill));
    }
    if share < 1.0 {
        track = track.child(el().h(4.0).w(0.0).grow(1.0 - share));
    }
    track
}

/// `RESERVED_FILL`: 2-point stripes, 5 points apart, from the lower left to the upper right.
fn reserved_hatch(p: &Pal) -> El {
    let ink = p.text3.alpha(p.text3.a * 0.45);
    canvas_with(move |[w, h], _| {
        // Along the edge a stripe is as wide as its diagonal: `sqrt(2)` times 2 and 5 points.
        let (wide, step) = (2.0 * std::f32::consts::SQRT_2, 5.0 * std::f32::consts::SQRT_2);
        let mut shape = Shape::new();
        let mut from = 0.0;
        while from < w + h {
            let mid = from + wide / 2.0;
            shape = shape.stroke(vec![[mid - h, h], [mid, 0.0]], 2.0, ink);
            from += step;
        }
        shape
    })
    .w_full()
    .h_full()
    .a11y_hidden()
}

/// The 8-point dot before a legend row's name.
fn swatch(fill: Color) -> El {
    el().w(8.0).h(8.0).radius(RADII.pill).fill(fill)
}

/// `ContextStatus`: a soft pill as wide as its words, green while healthy and amber once compaction is
/// near or running.
pub fn context_status(key: &'static str, note: String, warning: bool, p: &Pal, t: &Type) -> El {
    let tone = p.status(if warning { Tone::Warning } else { Tone::Green });
    row().w_full().child(
        row()
            .key(format!("{key}-pill"))
            .items_start()
            .gap(6.0)
            .px(10.0)
            .py(4.0)
            .min_w(0.0)
            .shrink()
            .radius(RADII.control)
            .fill(tone.surface)
            .child(el().w(6.0).h(6.0).mt((t.small.line_height - 6.0) / 2.0).radius(RADII.pill).fill(tone.ink))
            .child(text(note).key(key).font(t.small).color(tone.ink).wrap().min_w(0.0).shrink()),
    )
}

/// Renders `PromptCacheTimer` (`role="group"`, `"Prompt cache"`).
pub fn prompt_cache_timer_view(cache: &PromptCacheWindow, now_ms: f64, p: &Pal, t: &Type) -> El {
    let expires_at = cache.last_request_at + cache.ttl_ms;
    let remaining = (expires_at - now_ms).clamp(0.0, cache.ttl_ms);
    let lapsed = remaining == 0.0;
    let low = !lapsed && remaining <= 60_000.0;
    let right_label = if lapsed { "Likely expired".to_owned() } else { format!("{} left", cache_time_left(remaining)) };
    let right_color = if lapsed {
        p.text3
    } else if low {
        p.support[2].fill
    } else {
        p.text
    };
    let footnote = if lapsed {
        "The next request may need to rebuild it.".to_owned()
    } else {
        format!("Kept for {} after each request.", cache_lifetime(cache.ttl_ms))
    };
    let ratio = if cache.ttl_ms > 0.0 { (remaining / cache.ttl_ms) as f32 } else { 0.0 };
    let bar_fill = if low { p.support[2].fill } else { p.accent };

    col()
        .key("prompt-cache-timer")
        .role("group")
        .label("Prompt cache")
        .w_full()
        .gap(6.0)
        .mt(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::CLOCK, 14.0).color(p.text3))
                .child(text("Prompt cache").font(t.small).color(p.text2))
                .child(el().grow(1.0))
                .child(text(right_label).key("prompt-cache-remaining").font(t.small).color(right_color)),
        )
        .child(share_bar(ratio, bar_fill, p))
        .child(text(footnote).font(t.mini).color(p.text3).wrap())
}

/// Renders the 100-tile grid (`role="img"`, 20 columns by default).
pub fn context_tiles_view(pressure: &ChatContextPressure, columns: usize, p: &Pal) -> El {
    let tiles = context_tiles(pressure, p);
    let label = context_tiles_label(pressure, p);
    let cols = columns.max(1);
    let mut grid = col()
        .key("context-tiles-grid")
        .role("img")
        .label(label)
        .description(format!("repeat({cols}, minmax(0, 1fr))"))
        .w_full();

    // `gap-[3px]` as half a gap round every tile, so a row as many times wider than tall as it has
    // tiles keeps each one square at any width.
    for (r_idx, chunk) in tiles.chunks(cols).enumerate() {
        let mut r = row().key(format!("context-tiles-row-{r_idx}")).w_full().aspect_ratio(cols as f32);
        for (c_idx, tile) in chunk.iter().enumerate() {
            let idx = r_idx * cols + c_idx;
            let mut cell =
                el().key(format!("context-tile-{idx}")).description(tile.kind()).w_full().h_full().radius(3.0);
            cell = match tile {
                ContextTile::Used(seg) => cell.fill(seg.color),
                ContextTile::Reserved => cell.clip_rounded(3.0).child(reserved_hatch(p)),
                ContextTile::Free => cell.fill(p.control),
            };
            if let Some(title) = tile.title() {
                cell = cell.label(title.to_owned());
            }
            r = r.child(el().w(0.0).grow(1.0).h_full().padding(1.5).child(cell));
        }
        grid = grid.child(r);
    }
    grid
}

/// Renders `ContextBreakdown` (`renderer/components/context-breakdown.tsx`).
#[allow(clippy::too_many_arguments, reason = "mirrors React ContextBreakdown props 1:1")]
pub fn context_breakdown_view<H: 'static>(
    pressure: &ChatContextPressure,
    compacting: bool,
    layout: ContextBreakdownLayout,
    now_ms: Option<f64>,
    deferred_open: bool,
    on_toggle_deferred: Option<fn(&mut H, &mut rune::Tx)>,
    p: &Pal,
    t: &Type,
) -> El {
    let percent = context_pressure_percent(pressure.percent_of_usable_input);
    let approaching = context_approaching(pressure, compacting);
    let segments = context_segments(pressure, p);
    let largest = segments.first().map_or(0.0, |s| s.tokens);
    let free = free_context_tokens(pressure);
    let deferred: &[DeferredContextCategory] = pressure.breakdown.as_ref().map_or(&[], |b| b.deferred.as_slice());
    let estimate = if pressure.source == ContextPressureSource::Estimated { "~" } else { "" };
    let tile_tokens = format_context_token_count(js_round(pressure.context_window / 100.0));
    let headline_color = if approaching { p.support[2].fill } else { p.text };

    // The figure is large and its word is not: one text, so it reads as one.
    let figure = context_percent_label(percent, pressure.context_tokens);
    let figure_style = match layout {
        ContextBreakdownLayout::Panel => TextStyle { size: t.regular.size * 3.0, ..t.heading1 },
        ContextBreakdownLayout::Card => t.heading1,
    };
    let word = Span::new(figure.len(), figure.len() + " used".len())
        .size(t.regular.size)
        .weight(t.regular.weight)
        .color(p.text2);
    let headline = row()
        .key("context-breakdown-headline")
        .w_full()
        .items_baseline()
        .justify_between()
        .flex_wrap()
        .gap(12.0)
        .child(
            text(format!("{figure} used"))
                .key("context-breakdown-percent")
                .font(figure_style)
                .color(headline_color)
                .spans(vec![word]),
        )
        .child(
            text(format!(
                "{estimate}{} of {} usable",
                format_context_token_count(pressure.context_tokens),
                format_context_token_count(pressure.input_budget_tokens)
            ))
            .key("context-breakdown-usable")
            .font(t.small)
            .color(p.text3),
        );

    let tiles = context_tiles_view(pressure, 20, p);
    let caption = text(format!(
        "Each tile is {tile_tokens} tokens, 1% of the {} window",
        format_context_token_count(pressure.context_window)
    ))
    .key("context-breakdown-caption")
    .font(t.mini)
    .color(p.text3)
    .wrap();

    let mut legend =
        col().key("context-breakdown-legend").role("list").label("Context by category").w_full().gap(10.0).mt(12.0);

    for seg in &segments {
        let share = if largest > 0.0 { ((seg.tokens / largest) as f32).max(0.015) } else { 0.015 };
        let of_window = percent_of_window_label(seg.tokens, pressure.context_window);
        let top = row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                row().items_center().gap(8.0).min_w(0.0).shrink().child(swatch(seg.color)).child(
                    text(seg.label.clone())
                        .key(format!("legend-label-{}", seg.key))
                        .font(t.regular)
                        .color(p.text)
                        .truncate(),
                ),
            )
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .child(text(format_context_token_count(seg.tokens)).font(t.small).color(p.text3))
                    // `min-w-[3.2em] text-right`: the shares stand in a column of their own.
                    .child(
                        row()
                            .min_w(t.small.size * 3.2)
                            .justify_end()
                            .child(text(of_window).font(t.small).color(p.text2)),
                    ),
            );
        let bar = share_bar(share, seg.color, p);
        legend = legend.child(
            col().key(format!("legend-item-{}", seg.key)).role("listitem").w_full().gap(4.0).child(top).child(bar),
        );
    }

    let quiet_row = |key: &str, label: &str, tokens: f64, swatch: El, not_counted: bool| {
        let mut r = row()
            .key(format!("legend-item-{key}"))
            .role("listitem")
            .w_full()
            .items_center()
            .gap(8.0)
            .child(swatch)
            .child(text(label.to_owned()).key(format!("legend-label-{key}")).font(t.small).color(p.text3).truncate());
        if not_counted {
            r = r.child(text("not counted").font(t.mini).color(p.text3));
        }
        r.child(el().grow(1.0)).child(text(format_context_token_count(tokens)).font(t.small).color(p.text3))
    };

    let hatched = el().w(8.0).h(8.0).clip_rounded(4.0).child(reserved_hatch(p));
    legend = legend
        .child(el().w_full().h(1.0).fill(p.separator))
        .child(quiet_row("reserved", "Reserved for response", pressure.reserved_tokens, hatched, false))
        .child(quiet_row("free", "Free space", free, swatch(p.control), false));

    for entry in deferred {
        legend = legend.child(quiet_row(
            &format!("deferred-{}", entry.id),
            "MCP tools (deferred)",
            entry.tokens,
            // An empty ring: these are not in the window yet.
            el().w(8.0).h(8.0).radius(RADII.pill).border(1.5, p.text3),
            true,
        ));
    }

    let mut body = col()
        .key("context-breakdown")
        .w_full()
        .child(headline)
        .child(col().w_full().mt(12.0).mb(6.0).child(tiles))
        .child(caption)
        .child(legend);

    for entry in deferred {
        let fold_label = format!("MCP tools by server {}", entry.count.round() as u64);
        let mut fold_btn = row()
            .key(format!("deferred-fold-{}", entry.id))
            .role("button")
            .label(fold_label)
            .expanded(deferred_open)
            .w_full()
            .items_center()
            .gap(8.0)
            .mt(6.0)
            .min_h(32.0)
            .button_shape()
            .hover_fill(p.list_hover)
            .child(
                icon(
                    if deferred_open {
                        &aiden_icons::lucide::CHEVRON_DOWN
                    } else {
                        &aiden_icons::lucide::CHEVRON_RIGHT
                    },
                    14.0,
                )
                .color(p.text3),
            )
            .child(text("MCP tools by server").font(t.regular).color(p.text2))
            .child(el().grow(1.0))
            .child(text(format!("{}", entry.count.round() as u64)).font(t.small).color(p.text3));
        if let Some(toggle) = on_toggle_deferred {
            fold_btn = fold_btn.on_press(toggle);
        }
        body = body.child(fold_btn);
        if deferred_open {
            let mut list = col()
                .key(format!("deferred-servers-{}", entry.id))
                .role("list")
                .label("MCP tools by server")
                .w_full()
                .gap(4.0)
                .pl(24.0)
                .pt(4.0);
            for server in &entry.servers {
                let count = server.count.round() as u64;
                let noun = if count == 1 { "tool" } else { "tools" };
                list = list.child(
                    row()
                        .key(format!("deferred-server-{}", server.name))
                        .role("listitem")
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .child(text(server.name.clone()).font(t.small).color(p.text2).truncate())
                        .child(el().grow(1.0))
                        .child(text(format!("{count} {noun}")).font(t.small).color(p.text3))
                        .child(text(format_context_token_count(server.tokens)).font(t.small).color(p.text3)),
                );
            }
            body = body.child(list);
        }
    }

    if let Some(cache) = &pressure.prompt_cache {
        let current_now = now_ms.unwrap_or(cache.last_request_at);
        body = body.child(prompt_cache_timer_view(cache, current_now, p, t));
    }

    let mut note_text = compaction_note(pressure, approaching, compacting);
    if !deferred.is_empty() {
        note_text.push_str(" Deferred tools load through tool search and aren't counted until used.");
    }
    let status = context_status("context-breakdown-note", note_text, approaching, p, t)
        .key("context-breakdown-status")
        .role("note")
        .mt(12.0);

    body.child(status)
}
