//! `ActivityFeed` (`renderer/components/activity-feed.tsx`): a three-row ticker while a turn
//! runs, one deterministic summary once it settles, expandable to the flat trail.

use aiden_ui::ShapeExt as _;
use std::collections::BTreeMap;

use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, AgentStepStatus, GenerationTimeline, GenerationTimelineStatus};
use aiden_shared::command_output::is_valid_command_tool_call_id;
use aiden_transcript_core::activity_files::{actionable_file_target, actionable_produced_file_path};
use aiden_transcript_core::steps::{
    ActivityLine, ActivityTone, activity_issue_count, activity_line, activity_line_text, is_compact_context_only,
    is_stopped_by_user, summarize_activity,
};
use aiden_transcript_core::work_details::{WorkDetailsMode, work_details_open};
use aiden_ui::components::file_actions::{
    FileAction, FileActionHooks, FileActionsOffer, FileMenuUi, file_name_link, file_row,
};
use aiden_ui::focus::FocusExt as _;
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, col, icon, row, text};

use crate::command_output_panel::{self, CommandOutputPanelUi};
use crate::host::TranscriptHost;
use crate::shimmer::{estimate_width, shimmer_over, shimmer_running};

/// Rows kept in the collapsed ticker; the topmost sits under the fade mask.
pub const TICKER_ROWS: usize = 3;
/// The claim-check note.
pub const SUCCESS_NOT_VERIFIED: &str = "Success not verified";
pub const SUCCESS_NOT_VERIFIED_BODY: &str =
    "A required action or check did not complete. Review the issues above before relying on this response.";

/// `compactLineCount`: 1240 → `1.2k`, 17 → `17`.
pub fn compact_line_count(value: f64) -> String {
    let short = |v: f64| {
        if v < 10.0 {
            let s = format!("{v:.1}");
            s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
        } else {
            format!("{}", v.round())
        }
    };
    if value < 1_000.0 {
        format!("{value}")
    } else if value < 1_000_000.0 {
        format!("{}k", short(value / 1_000.0))
    } else {
        format!("{}m", short(value / 1_000_000.0))
    }
}

/// The command whose live output a trail row can show (`canInspectOutput`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRef {
    /// The generation that runs it.
    pub stream_id: String,
    /// Its public call id.
    pub tool_call_id: String,
}

/// One rendered line of the feed.
#[derive(Clone, Debug, PartialEq)]
pub struct LineModel {
    pub id: String,
    pub line: ActivityLine,
    /// `(additions, deletions)` when either is non-zero.
    pub changes: Option<(f64, f64)>,
    /// `File {op} · {basename}` and its full path.
    pub produced: Option<(String, String)>,
    /// The row shimmers (a running call, or one still writing its arguments).
    pub active: bool,
    /// A `run_command` call's output can be looked at.
    pub command: Option<CommandRef>,
    /// The workspace file the line names, when it can be opened (`actionableFileTarget`).
    pub target_path: Option<String>,
    /// The file the step made, when it can be opened (`actionableProducedFilePath`).
    pub produced_path: Option<String>,
}

impl LineModel {
    fn new(timeline: &GenerationTimeline, step: &AgentStep) -> Self {
        let stopped = is_stopped_by_user(timeline, step);
        let line = activity_line(step, stopped);
        let (changes, produced, active) = match step {
            AgentStep::Tool(tool) => {
                let changes = tool
                    .line_changes
                    .as_ref()
                    .filter(|c| c.additions != 0.0 || c.deletions != 0.0)
                    .map(|c| (c.additions, c.deletions));
                let produced = tool.extra.get("producedFile").and_then(|f| {
                    let path = f.get("relativePath")?.as_str()?;
                    let op = f.get("operation")?.as_str()?;
                    let base = path.rsplit('/').next().unwrap_or(path);
                    Some((format!("File {op} · {base}"), path.to_owned()))
                });
                let active = matches!(tool.status, AgentStepStatus::Pending | AgentStepStatus::Running);
                (changes, produced, active)
            }
            AgentStep::Thinking(thinking) => (None, None, thinking.finished_at.is_none()),
        };
        let command = match step {
            AgentStep::Tool(tool)
                if tool.tool_name == "run_command"
                    && !timeline.generation_id.is_empty()
                    && is_valid_command_tool_call_id(&tool.tool_call_id) =>
            {
                Some(CommandRef { stream_id: timeline.generation_id.clone(), tool_call_id: tool.tool_call_id.clone() })
            }
            _ => None,
        };
        let target_path = actionable_file_target(step, &line);
        let produced_path = actionable_produced_file_path(step);
        Self { id: step.id().to_owned(), line, changes, produced, active, command, target_path, produced_path }
    }

    /// `activityLineText`.
    pub fn text(&self) -> String {
        match &self.line.object {
            Some(o) => format!("{} {o}", self.line.verb),
            None => self.line.verb.clone(),
        }
    }
}

/// The header: the ticker or the summary.
#[derive(Clone, Debug, PartialEq)]
pub enum FeedHeader {
    /// The last [`TICKER_ROWS`] lines, newest last.
    Ticker { rows: Vec<LineModel>, masked: bool, announce: String, live: bool },
    /// One line: the summary, or a lone compaction's own line.
    Summary { text: Option<String>, line: Option<Box<LineModel>>, shimmer: bool },
}

/// The feed's whole presentation.
#[derive(Clone, Debug, PartialEq)]
pub struct FeedModel {
    pub header: FeedHeader,
    pub issues: usize,
    /// It expands into a trail (false: one quiet line).
    pub disclosure: bool,
    pub open: bool,
    /// The trail rows (empty when the header already tells the lone step).
    pub trail: Vec<LineModel>,
    pub claim_check: bool,
}

/// `1 issue` / `N issues`.
pub fn issues_label(n: usize) -> String {
    if n == 1 { "1 issue".to_owned() } else { format!("{n} issues") }
}

impl FeedModel {
    /// `None` when there is nothing to show (no timeline, or no steps).
    pub fn new(
        timeline: Option<&GenerationTimeline>,
        mode: WorkDetailsMode,
        retain_details: bool,
        choice: Option<bool>,
    ) -> Option<Self> {
        let visible = timeline.filter(|t| !t.steps.is_empty())?;
        let running = visible.status == GenerationTimelineStatus::Running;
        let issues = activity_issue_count(visible);
        let claim_check = visible.claim_check.is_some();
        let attention = claim_check || issues > 0;
        let eligible = running || retain_details;
        let open = choice.unwrap_or(attention || work_details_open(mode, eligible));
        let compact_only = is_compact_context_only(&visible.steps);
        let step_in_header = compact_only && issues == 0;
        let disclosure = !step_in_header || claim_check;
        let show_ticker = mode == WorkDetailsMode::Standard && (running || retain_details) && (!open || !disclosure);
        let lines: Vec<LineModel> = visible.steps.iter().map(|s| LineModel::new(visible, s)).collect();
        let newest = lines.last().cloned();
        let header = match newest {
            Some(newest) if show_ticker => {
                let start = lines.len().saturating_sub(TICKER_ROWS);
                let rows = lines[start..].to_vec();
                let step = visible.steps.last();
                let announce = step.map_or_else(String::new, |s| activity_line_text(s, is_stopped_by_user(visible, s)));
                let _ = newest;
                FeedHeader::Ticker { masked: rows.len() == TICKER_ROWS, rows, announce, live: running }
            }
            newest if step_in_header => {
                FeedHeader::Summary { text: None, line: newest.map(Box::new), shimmer: running }
            }
            _ => FeedHeader::Summary { text: Some(summarize_activity(visible)), line: None, shimmer: running },
        };
        Some(Self {
            header,
            issues,
            disclosure,
            open: open && disclosure,
            trail: if step_in_header { Vec::new() } else { lines },
            claim_check,
        })
    }
}

/// The ticker window's height: three 24 px rows (`TICKER_ROWS`, `h-6`).
const TICKER_WINDOW_H: f32 = 72.0;
/// `.activity-feed-window[data-masked]`: transparent at the top edge to opaque at 45%.
pub const TICKER_MASK_FADE: f32 = 0.45 * TICKER_WINDOW_H;
/// `aiden-activity-row-in 120ms ease-out`: a new ticker row fades in.
pub const ROW_IN_S: f32 = 0.12;

/// A ticker row's entrance: `aiden-activity-row-in`, an opacity-only fade over 120 ms. Rows
/// leave without motion (the CSS has no exit), and under Reduce Motion they land at once.
fn row_in(cell: El, reduced: bool) -> El {
    let at_once = || rune::Anim::new(rune::Curve::tween(0.001, rune::Easing::cubic(0.0, 0.0, 1.0, 1.0)));
    let enter = if reduced { at_once() } else { rune::Anim::new(rune::Curve::tween(ROW_IN_S, rune::Easing::EASE_OUT)) };
    cell.transition(rune::Transition::opacity()).transition_motion(enter, at_once())
}

fn tone_ink(tone: ActivityTone, theme: &MarkdownTheme) -> rune::Color {
    match tone {
        ActivityTone::Error => theme.pal.status(Tone::Red).ink,
        ActivityTone::Warning => theme.pal.support[2].fill,
        ActivityTone::Normal => theme.pal.text2,
    }
}

/// `StepLine`'s text: the verb in its tone and the object in tertiary ink. `ink` paints every
/// span one colour instead, as `.agent-thinking-shimmer` does (its gradient fills the whole line,
/// tones included, through `-webkit-text-fill-color`).
fn step_text(m: &LineModel, theme: &MarkdownTheme, ink: Option<rune::Color>) -> El {
    step_text_and_object(m, theme, ink, theme.pal.text3).0
}

/// [`step_text`] with the object in `object_ink`, and where the object stands in it.
fn step_text_and_object(
    m: &LineModel,
    theme: &MarkdownTheme,
    ink: Option<rune::Color>,
    object_ink: rune::Color,
) -> (El, std::ops::Range<usize>) {
    let p = &theme.pal;
    let verb_font = rune::TextStyle { weight: 500.0, ..theme.ty.mini };
    let mut content = m.line.verb.clone();
    let mut spans = vec![
        rune::Span::new(0, content.len()).color(ink.unwrap_or_else(|| tone_ink(m.line.tone, theme))).weight(500.0),
    ];
    let mut named = 0..0;
    if let Some(object) = &m.line.object {
        content.push(' ');
        named = content.len()..content.len() + object.len();
        content.push_str(object);
        spans.push(rune::Span::new(named.start - 1, named.end).color(ink.unwrap_or(object_ink)).weight(400.0));
    }
    (rune::rich(content, spans).font(verb_font).color(ink.unwrap_or(p.text2)), named)
}

/// `StepLine`: verb, object, line totals and produced-file provenance.
fn step_line(
    key: &str,
    m: &LineModel,
    theme: &MarkdownTheme,
    wrap: bool,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let line = step_text(m, theme, None).key(format!("{key}-text"));
    let line = crate::chat_find_bar::painted(find, if wrap { line.wrap() } else { line.truncate() });
    step_row(key, m, theme, line, None, find)
}

/// A trail row whose file can be opened: its name and its badge are buttons (`onOpenFile`).
fn openable_step_line<H: TranscriptHost + 'static>(
    key: &str,
    m: &LineModel,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let p = &theme.pal;
    let object_ink = if m.target_path.is_some() { p.text2 } else { p.text3 };
    let (mut line, named) = step_text_and_object(m, theme, None, object_ink);
    line = line.key(format!("{key}-text"));
    if let Some(path) = &m.target_path {
        line = file_name_link::<H>(line, named, path, file_hooks(), p);
    }
    let badge_key = format!("{key}-badge");
    let open_badge = m.produced_path.clone().map(|path| -> PressBadge {
        Box::new(move |chip: El| {
            chip.role("button")
                .key(badge_key)
                .focusable(true)
                .press_on_return()
                .hover_group_pointer()
                .group_color(p.text)
                .focus_offset(p, 1.0)
                .on_press(move |h: &mut H, tx: &mut rune::Tx| h.activity_file_action(FileAction::Open, &path, tx))
        })
    });
    step_row(key, m, theme, crate::chat_find_bar::painted(find, line.wrap()), open_badge, find)
}

type PressBadge<'a> = Box<dyn FnOnce(El) -> El + 'a>;

/// How the rows of a feed reach the transcript's owner.
fn file_hooks<H: TranscriptHost + 'static>() -> FileActionHooks<H> {
    FileActionHooks {
        menu: |h| &mut h.transcript_ui_mut().file_menu,
        run: |h, action, path, tx| h.activity_file_action(action, path, tx),
    }
}

/// A ticker row's line while it shimmers: the whole line in secondary ink with the primary band
/// sweeping across it (`TickerRow`'s `agent-thinking-shimmer` span).
fn shimmering_step_line(
    key: &str,
    m: &LineModel,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let p = &theme.pal;
    let font = rune::TextStyle { weight: 500.0, ..theme.ty.mini };
    let base = step_text(m, theme, Some(p.text2)).key(format!("{key}-text")).truncate();
    let base = crate::chat_find_bar::painted(find, base);
    let lit = step_text(m, theme, Some(p.text)).nowrap();
    let sweep = shimmer_over(key, base, lit, estimate_width(&m.text(), &font)).min_w(0.0).clip_rounded(0.0);
    step_row(key, m, theme, sweep, None, find)
}

fn step_row(
    key: &str,
    m: &LineModel,
    theme: &MarkdownTheme,
    line: El,
    open_badge: Option<PressBadge<'_>>,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let mut out = row().key(key.to_owned()).items_center().min_w(0.0).child(line);
    if let Some((additions, deletions)) = m.changes {
        let code = rune::TextStyle { size: t.mini.size * 0.9, weight: 500.0, ..t.code };
        let counts = row()
            .role("group")
            .label(format!("{additions} additions, {deletions} deletions"))
            .ml(4.0)
            .gap(4.0)
            .child(text(format!("+{}", compact_line_count(additions))).font(code).color(p.support[1].fill).nowrap())
            .child(text(format!("−{}", compact_line_count(deletions))).font(code).color(p.support[0].fill).nowrap());
        out = out.child(crate::chat_find_bar::painted(find, counts));
    }
    if let Some((label, path)) = &m.produced {
        let chip = text(label.clone())
            .font(t.mini)
            .color(p.text2)
            .ml(8.0)
            .px(8.0)
            .py(2.0)
            .radius(aiden_theme::generated::RADII.control)
            .fill(p.list_hover)
            .help(path.clone());
        let chip = match open_badge {
            Some(open) => open(chip),
            None => chip,
        };
        out = out.child(crate::chat_find_bar::painted(find, chip));
    }
    out
}

/// Whether `timeline` renders an expandable activity disclosure and whether it is open.
/// Returns `None` when nothing renders or the feed is a non-disclosure lone compaction line.
pub fn disclosure_open(
    timeline: Option<&GenerationTimeline>,
    mode: WorkDetailsMode,
    retain_details: bool,
    choice: Option<bool>,
) -> Option<bool> {
    let visible = timeline.filter(|t| !t.steps.is_empty())?;
    let running = visible.status == GenerationTimelineStatus::Running;
    let issues = activity_issue_count(visible);
    let claim_check = visible.claim_check.is_some();
    let compact_only = is_compact_context_only(&visible.steps);
    let step_in_header = compact_only && issues == 0;
    let disclosure = !step_in_header || claim_check;
    if !disclosure {
        return None;
    }
    let attention = claim_check || issues > 0;
    let eligible = running || retain_details;
    Some(choice.unwrap_or(attention || work_details_open(mode, eligible)))
}

/// What a feed draws besides its model; the default is a plain feed.
#[derive(Clone, Copy, Default)]
pub struct FeedSlots<'a> {
    /// Find-in-chat painting over the lines, labels and notices a reader can see; a shimmer's
    /// duplicate copy is painted once, through its base line.
    pub find: Option<&'a crate::chat_find_bar::FindPaint<'a>>,
    /// The scrollport's sticky top inset (`--scroll-area-sticky-top`, the measured toolbar
    /// height): the disclosure header sticks just below the overlaid toolbar.
    pub sticky_top: f32,
    /// Live drawn-rect handles (`El::drawn_rect_into`) that report pre-collapse geometry.
    pub sticky_lives: Option<&'a crate::ui::StickyLives>,
    /// The open command output panels. Without them no row offers its output.
    pub command_outputs: Option<&'a BTreeMap<String, CommandOutputPanelUi>>,
    /// What the trail's rows can do with the files they name, and their open menu.
    pub files: Option<(FileActionsOffer, &'a FileMenuUi)>,
}

/// The feed for `timeline`, keyed `key`; the disclosure choice lives in the host's UI state.
pub fn view<H: TranscriptHost + 'static>(key: &str, model: &FeedModel, paused: bool, theme: &MarkdownTheme) -> El {
    view_with_slots::<H>(key, model, paused, theme, &FeedSlots::default())
}

/// [`view`] with everything the transcript draws into it.
pub fn view_with_slots<H: TranscriptHost + 'static>(
    key: &str,
    model: &FeedModel,
    paused: bool,
    theme: &MarkdownTheme,
    slots: &FeedSlots<'_>,
) -> El {
    let FeedSlots { find, sticky_top, sticky_lives, command_outputs, files } = *slots;
    let p = &theme.pal;
    let t = &theme.ty;
    let (header_content, header_label, is_ticker): (El, Option<String>, bool) = match &model.header {
        FeedHeader::Ticker { rows, masked, announce, live } => {
            let mut stack = col().key(format!("{key}-stack"));
            for m in rows {
                let line_key = format!("{key}-row-{}", m.id);
                let line = if shimmer_running(m.active, paused, theme.reduced_motion) {
                    shimmering_step_line(&line_key, m, theme, find)
                } else {
                    step_line(&line_key, m, theme, false, find)
                };
                let cell = row().key(format!("{key}-tick-{}", m.id)).h(24.0).items_center().min_w(0.0).child(line);
                stack = stack.child(row_in(cell, theme.reduced_motion));
            }
            let mut window = col().key(format!("{key}-window")).grow(1.0).min_w(0.0).clip_rounded(0.0).child(stack);
            if *masked {
                // `mask-image: linear-gradient(transparent 0%, black 45%)` over the 72 px window.
                window = window.clip_fade_linear(0.0, TICKER_MASK_FADE, 0.0, 0.0);
            }
            if *live {
                window = window.role("status").live_region(LiveRegion::Polite).label(announce.clone());
            }
            (window, Some(announce.clone()), true)
        }
        FeedHeader::Summary { text: Some(summary), shimmer, .. } => (
            crate::shimmer::shimmer_label_with_find(
                &format!("{key}-summary"),
                summary,
                *shimmer,
                paused || theme.reduced_motion,
                t.small_strong,
                p,
                find,
            ),
            Some(summary.clone()),
            false,
        ),
        FeedHeader::Summary { line: Some(line), .. } => {
            (step_line(&format!("{key}-summary"), line, theme, false, find), Some(line.text()), false)
        }
        FeedHeader::Summary { .. } => (row(), None, false),
    };
    // `-mx-1.5 … px-1.5`: the label lines up with the reply text while the hover and focus fill
    // reaches 6 px past the column on each side (stretch plus negative margins widens it 12 px).
    let mut header =
        row().key(format!("{key}-header")).self_stretch().mx(-6.0).gap(8.0).px(6.0).py(2.0).child(header_content);
    header = if is_ticker { header.items_end() } else { header.items_center() };
    if model.issues > 0 {
        let issues = text(issues_label(model.issues)).font(t.small_strong).color(p.support[2].fill).nowrap();
        header = header.child(crate::chat_find_bar::painted(find, issues));
    }
    if !model.disclosure {
        return col().key(key.to_owned()).w_full().child(header);
    }
    let toggle = key.to_owned();
    let open = model.open;
    if let Some(label) = header_label {
        header = header.label(label);
    }
    let sticky_inset = if sticky_top.is_finite() { sticky_top.max(0.0) } else { 0.0 };
    header = header
        .role("button")
        .focusable(true)
        .expanded(open)
        .button_shape()
        // `.transcript-sticky-header`: sticks just below the overlaid toolbar with an opaque
        // surface fill so scrolled trail text never bleeds through, and draws above its siblings.
        .sticky_top(sticky_inset)
        .fill(p.window_base)
        .hover_fill(aiden_ui::pal::opaque_over(p.list_hover, p.window_base))
        .focus_fill(aiden_ui::pal::opaque_over(p.list_selection, p.window_base))
        .no_focus_ring()
        .child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, 14.0).color(p.text3).a11y_hidden().rotate(if open {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        }))
        .on_press(move |h: &mut H, tx: &mut rune::Tx| {
            let next_open = !open;
            let ui = h.transcript_ui_mut();
            let geom = if open { ui.sticky_geometry(&toggle) } else { None };
            if open {
                let entry = ui.sticky_sections.entry(toggle.clone()).or_default();
                entry.sync_open(true, None);
                if let Some(g) = geom {
                    entry.note_collapse(false, g);
                }
            }
            ui.activity_choice.insert(toggle.clone(), next_open);
            ui.sync_activity_collapse(&toggle, next_open, geom, tx);
        });
    if open && let Some(lives) = sticky_lives {
        header = header.drawn_rect_into(&lives.header);
    }
    let mut section = col().key(key.to_owned()).w_full().child(header);
    if open {
        if let Some(lives) = sticky_lives {
            section = section.drawn_rect_into(&lives.section);
        }
        let header_key = format!("{key}-header");
        let section_key = key.to_owned();
        // `restoreAfterCollapse`: when the trail holding focus goes away (an automatic collapse),
        // nothing is focused any more and focus returns to the section's header. Focus that left
        // for another control stays where it went. The trail itself takes focus only
        // programmatically (`tabIndex = -1`), never by Tab or a click.
        let mut body = col()
            .key(format!("{key}-trail"))
            .focusable(true)
            .keyboard_focus_only()
            .tab_index(-1)
            .on_focus_within_change(move |h: &mut H, within: bool, tx| {
                let entry = h.transcript_ui_mut().sticky_sections.entry(section_key.clone()).or_default();
                if within {
                    // Chromium's `:focus-visible` carries over to a programmatic `focus()` when the
                    // keyboard was driving, so the returned focus shows the header's focus fill.
                    entry.trail_focus_ring = tx.focus_visible();
                } else if tx.focused().is_none() {
                    let ring = std::mem::take(&mut entry.trail_focus_ring) || tx.focus_visible();
                    tx.focus(header_key.clone(), ring);
                } else {
                    entry.trail_focus_ring = false;
                }
            })
            .mt(2.0);
        if !model.trail.is_empty() {
            let mut list = col().role("list");
            for m in &model.trail {
                let line_key = format!("{key}-trail-{}", m.id);
                let path = m.produced_path.as_deref().or(m.target_path.as_deref());
                let offered = files.zip(path).filter(|((offer, _), _)| offer.any());
                let line = match offered {
                    Some(((offer, _), _)) if offer.open => openable_step_line::<H>(&line_key, m, theme, find),
                    _ => step_line(&line_key, m, theme, true, find),
                };
                if let Some(((offer, menu), path)) = offered {
                    let motion = aiden_ui::Motion::new(theme.reduced_motion);
                    let row_key = format!("{key}-file-{}", m.id);
                    let item = file_row::<H>(&row_key, line, path, offer, menu, file_hooks(), &motion, p, t);
                    list = list.child(item.min_h(20.0).py(1.0).role("listitem"));
                    continue;
                }
                let item = match m.command.as_ref().zip(command_outputs) {
                    None => row().min_h(20.0).py(1.0).child(line),
                    Some((command, panels)) => {
                        let open = panels.get(&command_output_panel::panel_key(key, &m.id));
                        let toggle = command_output_panel::toggle::<H>(key, &m.id, command, open.is_some(), theme);
                        let head = row().min_w(0.0).items_start().gap(4.0).child(toggle).child(line);
                        let mut item = col().min_w(0.0).min_h(20.0).py(1.0).child(head);
                        if let Some(open) = open {
                            let panel = command_output_panel::panel(key, &m.id, &open.output, theme);
                            item = item.child(crate::chat_find_bar::painted(find, panel));
                        }
                        item
                    }
                };
                list = list.child(item.role("listitem"));
            }
            body = body.child(list);
        }
        if model.claim_check {
            let warn = p.status(Tone::Warning);
            let notice = col()
                .min_w(0.0)
                .child(text(SUCCESS_NOT_VERIFIED).font(t.small_strong).color(warn.ink))
                .child(text(SUCCESS_NOT_VERIFIED_BODY).font(t.small).color(p.text2).wrap().mt(2.0));
            body = body.child(
                row()
                    .role("note")
                    .mt(6.0)
                    .gap(8.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(aiden_theme::generated::RADII.control)
                    .fill(warn.surface)
                    .child(icon(&aiden_icons::lucide::CIRCLE_ALERT, 14.0).color(warn.ink).a11y_hidden())
                    .child(crate::chat_find_bar::painted(find, notice)),
            );
        }
        section = section.child(body);
    }
    section
}
