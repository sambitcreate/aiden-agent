//! `ReasoningBlock` (`renderer/components/reasoning-block.tsx`): one quiet row that never opens
//! on its own; the reader opens it to full height.

use aiden_markdown::MarkdownTheme;
use aiden_transcript_core::reasoning::{ReasoningDisclosurePhase, latest_reasoning_line};
use aiden_ui::Motion;
use rune::{El, LiveRegion, col, icon, row, text};

use crate::host::TranscriptHost;
use crate::ui::ReasoningUi;

/// The default header.
pub const THINKING: &str = "Thinking";
/// The region's name under the default header.
pub const MODEL_REASONING: &str = "Model reasoning";

/// What one reasoning row shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ReasoningProps<'a> {
    pub key: &'a str,
    pub content: &'a str,
    /// Deltas may still arrive.
    pub streaming: bool,
    /// The model is thinking before its first answer token.
    pub active: bool,
    pub label: &'a str,
    /// The live shimmer pauses while scrolled away or while the window is hidden.
    pub paused: bool,
}

/// The computed row: everything a view or test reads.
#[derive(Clone, Debug, PartialEq)]
pub struct ReasoningModel {
    pub expanded: bool,
    pub readable: bool,
    /// The body is mounted (open or folding).
    pub body: bool,
    pub region_label: String,
    /// The line the row shows (kept while it fades).
    pub line: String,
    pub line_visible: bool,
    pub shimmer: bool,
}

impl ReasoningModel {
    pub fn new(props: &ReasoningProps<'_>, ui: &ReasoningUi) -> Self {
        let expanded = ui.phase == ReasoningDisclosurePhase::Open;
        let readable = !props.content.trim().is_empty();
        let live_line =
            if props.active && props.streaming { latest_reasoning_line(props.content) } else { String::new() };
        let line_visible = !live_line.is_empty() && !expanded;
        let line = if live_line.is_empty() { ui.last_line.clone() } else { live_line };
        Self {
            expanded,
            readable,
            body: readable && ui.phase != ReasoningDisclosurePhase::Closed,
            region_label: if props.label == THINKING { MODEL_REASONING.to_owned() } else { props.label.to_owned() },
            line,
            line_visible,
            shimmer: props.active,
        }
    }
}

/// Keeps the last live line so it can fade in place once thinking ends.
pub fn remember_line(ui: &mut ReasoningUi, props: &ReasoningProps<'_>) {
    if props.active && props.streaming {
        let line = latest_reasoning_line(props.content);
        if !line.is_empty() {
            ui.last_line = line;
        }
    }
}

/// The row.
pub fn view<H: TranscriptHost + 'static>(props: &ReasoningProps<'_>, ui: &ReasoningUi, theme: &MarkdownTheme) -> El {
    view_with_find_and_sticky::<H>(props, ui, theme, None, 0.0, None)
}

/// [`view`] with Find-in-chat painting over the header label and the opened body. The rolling
/// live line is `a11y_hidden` (React hides it with `aria-hidden`), so it is never searched, and
/// the shimmer's duplicate copy is painted only once.
pub fn view_with_find<H: TranscriptHost + 'static>(
    props: &ReasoningProps<'_>,
    ui: &ReasoningUi,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    view_with_find_and_sticky::<H>(props, ui, theme, find, 0.0, None)
}

/// [`view_with_find`] with the scrollport's sticky top inset (`--scroll-area-sticky-top`, the
/// measured toolbar height) and optional live drawn-rect handles (`El::drawn_rect_into`) so the
/// Thinking header sticks just below the overlaid toolbar with an opaque `well` surface fill and
/// restores scroll when a stuck header is manually collapsed (`ReasoningBlock` +
/// `useStickySectionCollapse`).
pub fn view_with_find_and_sticky<H: TranscriptHost + 'static>(
    props: &ReasoningProps<'_>,
    ui: &ReasoningUi,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
    sticky_top: f32,
    sticky_lives: Option<&crate::ui::StickyLives>,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let m = ReasoningModel::new(props, ui);
    let motion = Motion::new(theme.reduced_motion);
    let body_key = format!("{}-body", props.key);
    let toggle_key = props.key.to_owned();
    let label = crate::shimmer::shimmer_label_with_find(
        &format!("{}-label", props.key),
        props.label,
        m.shimmer,
        props.paused,
        t.small_strong,
        p,
        find,
    );
    let line = text(m.line.clone())
        .key(format!("{}-line", props.key))
        .font(t.small)
        .color(p.text3)
        .truncate()
        .a11y_hidden()
        .grow(1.0)
        .opacity(if m.line_visible { 1.0 } else { 0.0 })
        .opacity_motion(motion.small());
    // `.transcript-sticky-header[data-surface="well"]`: opaque composite of `--surface-well`
    // over `--surface-background`, with hover (`--surface-list-hover`) and `:focus-visible`
    // (`--surface-list-selection`) layered on top so scrolled reasoning text never bleeds through.
    let well_base = crate::sticky::opaque_over(p.well, p.window_base);
    let sticky_inset = if sticky_top.is_finite() { sticky_top.max(0.0) } else { 0.0 };
    let mut header = row()
        .key(format!("{}-header", props.key))
        .role("button")
        .label(props.label.to_owned())
        .focusable(m.readable)
        .disabled(!m.readable)
        .expanded(m.expanded)
        .h(36.0)
        .w_full()
        .items_center()
        .gap(10.0)
        .px(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .sticky_top(sticky_inset)
        .fill(well_base)
        .hover_fill(crate::sticky::opaque_over(p.list_hover, well_base))
        .focus_fill(crate::sticky::opaque_over(p.list_selection, well_base))
        .no_focus_ring()
        .child(label)
        .child(line);
    if m.readable {
        let chevron = icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0)
            .color(p.text3)
            .a11y_hidden()
            .rotate(if m.expanded { std::f32::consts::FRAC_PI_2 } else { 0.0 });
        let was_expanded = m.expanded;
        header = header.child(chevron).on_press(move |h: &mut H, tx: &mut rune::Tx| {
            let now = h.now_ms();
            let animate = !h.reduced_motion();
            let ui = h.transcript_ui_mut();
            let geom = if was_expanded { ui.sticky_geometry(&toggle_key) } else { None };
            if was_expanded {
                let entry = ui.sticky_sections.entry(toggle_key.clone()).or_default();
                entry.sync_open(true, None);
                if let Some(g) = geom {
                    entry.note_collapse(false, g);
                }
            }
            ui.toggle_reasoning(&toggle_key, animate, now);
            let next_open = ui.reasoning(&toggle_key).phase == ReasoningDisclosurePhase::Open;
            ui.sync_activity_collapse(&toggle_key, next_open, geom, tx);
        });
        if m.body {
            header = header.controls(body_key.clone());
        }
    }
    if m.expanded
        && let Some(lives) = sticky_lives
    {
        header = header.drawn_rect_into(&lives.header);
    }
    let mut section =
        col().key(props.key.to_owned()).w_full().radius(aiden_theme::generated::RADII.card).fill(p.well).child(header);
    if m.expanded
        && let Some(lives) = sticky_lives
    {
        section = section.drawn_rect_into(&lives.section);
    }
    if !m.readable {
        section = section.role("status").live_region(LiveRegion::Polite).label(props.label.to_owned());
    }
    if m.body {
        let closing = ui.phase == ReasoningDisclosurePhase::Closing;
        let body = col()
            .key(body_key)
            .role("region")
            .label(m.region_label.clone())
            .px(14.0)
            .pb(12.0)
            .opacity(if closing { 0.0 } else { 1.0 })
            .opacity_motion(motion.small())
            .child(
                text(props.content.to_owned())
                    .font(rune::TextStyle { line_height: t.small.size * 1.625, ..t.small })
                    .color(p.text2)
                    .wrap(),
            );
        section = section.child(crate::chat_find_bar::painted(find, body));
    }
    section
}
