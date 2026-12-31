//! The Profile page (`renderer/main/profile-view.tsx`): the local profile name, the usage date
//! range, model activity, token mix and the private model ranking, and the profile snapshot.
//!
//! Every figure comes from this device's usage store; nothing here starts a request.

mod share_card;

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_limits::profile_share_data::{USAGE_RANGE_LABELS, usage_range_label};
use aiden_limits::usage_profile_data::{
    ActivityCell, UsageScoreMetric, build_activity_calendar, build_token_mix, compact_number, format_tracked_usd,
    group_thousands, profile_initials, rank_usage_models, usage_model_score,
};
use aiden_limits::usage_store::{UsageModelSummary, UsageSummary, UsageTokens};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, SelectSize, input_submitting, select_trigger};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog,
    dialog_footer, menu,
};
use aiden_ui::components::shell::{edge_faded, scroll_area};
use aiden_ui::components::text::{empty_state, separator};
use aiden_ui::pal::Tone;
use rune::{Color, El, Key, TextEdit, Tx, col, el, icon, row, text};

pub use share_card::{
    PROFILE_SHARE_CARD_KEY, PROFILE_SHARE_MODEL_CLIP_KEY, PROFILE_SHARE_NAME_CLIP_KEY, ProfileSharePixels,
    profile_share_card, profile_share_pixels,
};

use crate::Look;

pub const PROFILE_VIEW_KEY: &str = "profile-view";
pub const PROFILE_NAME_KEY: &str = "profile-name";
pub const PROFILE_NAME_INPUT_KEY: &str = "profile-name-input";
pub const PROFILE_NAME_EDIT_KEY: &str = "profile-name-edit";
pub const PROFILE_NAME_SAVE_KEY: &str = "profile-name-save";
pub const PROFILE_NAME_CANCEL_KEY: &str = "profile-name-cancel";
pub const PROFILE_SHARE_KEY: &str = "profile-share";
pub const PROFILE_RANGE_KEY: &str = "profile-range";
pub const PROFILE_METRIC_KEY: &str = "profile-model-metric";
pub const PROFILE_SHARE_DIALOG_KEY: &str = "profile-share-dialog";

/// `maxLength={80}`.
const NAME_LIMIT: usize = 80;
/// `@container usage-profile (max-width: 660px)`.
const NARROW_CONTENT: f32 = 660.0;
/// `@container chat-toolbar (max-width: 500px)`: the share button keeps its icon only.
const NARROW_TOOLBAR: f32 = 500.0;
/// `max-w-[340px]`: the snapshot's preview.
const PREVIEW_WIDTH: f32 = 340.0;
const CELL: f32 = 9.0;
const CELL_GAP: f32 = 3.0;

/// The name and figures a snapshot shows, held while its dialog is open.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileShareSnapshot {
    pub name: String,
    pub summary: UsageSummary,
}

/// The page's state.
#[derive(Debug, Default)]
pub struct ProfilePageState {
    /// `useProfile`: the name, or that it could not be read.
    pub name: Option<Result<String, String>>,
    pub editing: bool,
    pub draft: TextEdit,
    pub draft_focused: bool,
    /// `UsageDateRange`; empty reads as the default past year.
    pub range: String,
    /// `useUsageSummary`.
    pub usage: Option<Result<UsageSummary, String>>,
    pub range_open: bool,
    pub range_highlight: Option<usize>,
    pub metric: ScoreMetric,
    pub metric_open: bool,
    pub metric_highlight: Option<usize>,
    pub share_dialog: DialogState,
    pub share: Option<ProfileShareSnapshot>,
}

/// The ranking's measure; requests first, as React's initial state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoreMetric(pub UsageScoreMetric);

impl Default for ScoreMetric {
    fn default() -> Self {
        Self(UsageScoreMetric::Requests)
    }
}

impl ScoreMetric {
    const ALL: [(&'static str, &'static str, UsageScoreMetric); 3] = [
        ("requests", "Requests", UsageScoreMetric::Requests),
        ("tokens", "Tokens", UsageScoreMetric::Tokens),
        ("cost", "Cost", UsageScoreMetric::Cost),
    ];

    fn label(self) -> &'static str {
        Self::ALL.iter().find(|(_, _, metric)| *metric == self.0).map_or("", |(_, label, _)| label)
    }
}

impl ProfilePageState {
    /// The chosen range.
    pub fn range(&self) -> &str {
        if self.range.is_empty() { "1y" } else { &self.range }
    }

    /// The name, once read.
    pub fn name(&self) -> Option<&str> {
        self.name.as_ref()?.as_deref().ok()
    }

    /// The usage, once read.
    pub fn summary(&self) -> Option<&UsageSummary> {
        self.usage.as_ref()?.as_ref().ok()
    }

    /// `cancelEditing`: forgets the draft.
    pub fn cancel_editing(&mut self) {
        self.editing = false;
        self.draft = TextEdit::new("");
    }
}

/// What the page needs from the app.
pub trait ProfileHost: 'static {
    fn profile_page(&self) -> &ProfilePageState;
    fn profile_page_mut(&mut self) -> &mut ProfilePageState;
    /// `profileApi.setName(draft)`.
    fn profile_save_name(&mut self, tx: &mut Tx);
    /// `profile.refetch()`.
    fn profile_reload_name(&mut self);
    /// The range changed, or "Try again": reads the usage store.
    fn profile_reload_usage(&mut self);
    /// "Share…" / "Save…" in the snapshot dialog.
    fn profile_share_snapshot(&mut self, tx: &mut Tx);
    /// `capabilities.nativeShare`: the system share menu, else a file.
    fn profile_native_share(&self) -> bool;
    /// `normalize("NFKC")` of a label the snapshot shows.
    fn profile_fold_label(&self, label: &str) -> String;
    /// `ProviderIcon` of a ranked model at `size`.
    fn profile_provider_mark(&self, model: &UsageModelSummary, size: f32, look: &Look) -> El;
}

/// Where the page's header sits in the window (`ScrollArea title`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileFrame {
    /// The header band's height.
    pub header_h: f32,
    pub left_pad: f32,
    pub right_pad: f32,
    /// The page's width.
    pub width: f32,
    pub viewport: (f32, f32),
}

fn count(value: f64) -> String {
    group_thousands(&format!("{value}"))
}

/// `Jul 21, 2026`.
fn date_label(date: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut parts = date.splitn(3, '-').map(|part| part.parse::<usize>().unwrap_or_default());
    let (year, month, day) =
        (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let month = month.checked_sub(1).and_then(|index| MONTHS.get(index)).copied().unwrap_or_default();
    format!("{month} {day}, {year}")
}

/// `activityDescription`.
fn activity_description(cell: &ActivityCell) -> String {
    let label = date_label(&cell.date);
    if cell.requests == 0.0 {
        return format!("{label}: no model activity");
    }
    let tokens = if cell.reported_tokens > 0.0 {
        format!("{} reported tokens", count(cell.reported_tokens))
    } else {
        "no reported tokens".to_owned()
    };
    let unmetered = if cell.unmetered_requests > 0.0 {
        format!(", {} unmetered", count(cell.unmetered_requests))
    } else {
        String::new()
    };
    format!("{label}: {} requests, {tokens}{unmetered}", count(cell.requests))
}

fn sr_only(line: El) -> El {
    line.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

fn section_title(title: &str, note: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    col()
        .min_w(0.0)
        .child(text(title.to_owned()).role("heading").level(2).font(t.large_strong).color(p.text))
        .child(text(note.to_owned()).font(t.small).color(p.text2).mt(2.0).wrap())
}

/// An `EmptyState` that starts at the column's edge (`items-start px-0 text-left`).
fn leading_empty_state(title: &str, description: &str, look: &Look) -> El {
    empty_state(title, Some(description.to_owned()), None, true, &look.p, &look.t).items_start().px(0.0)
}

/// A bar filled to `share` of its width.
fn bar(share: f32, height: f32, fill: Color, track: Color) -> El {
    el().a11y_hidden()
        .w_full()
        .h(height)
        .radius(height / 2.0)
        .clip_rounded(height / 2.0)
        .fill(track)
        .child(el().h(height).w_frac(share.clamp(0.0, 1.0)).radius(height / 2.0).fill(fill))
}

fn cancel_editing(h: &mut dyn ProfileHost, tx: &mut Tx) {
    h.profile_page_mut().cancel_editing();
    tx.focus_when_shown(PROFILE_NAME_EDIT_KEY, tx.focus_visible());
}

fn draft_access<H: ProfileHost>(h: &mut H) -> &mut TextEdit {
    let draft = &mut h.profile_page_mut().draft;
    if draft.text.chars().count() > NAME_LIMIT {
        let kept: String = draft.text.chars().take(NAME_LIMIT).collect();
        draft.replace_text(kept);
    }
    draft
}

fn submit_name(h: &mut dyn ProfileHost, tx: &mut Tx) {
    if !h.profile_page().draft.text.trim().is_empty() {
        h.profile_save_name(tx);
    }
}

fn identity_failed<H: ProfileHost>(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    row()
        .key("profile-unavailable")
        .min_h(80.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .py(20.0)
        .child(col().min_w(0.0).child(text("Profile unavailable").font(t.strong).color(p.text)).child(
            text("Your usage is still stored privately on this device.").font(t.small).color(p.text2).mt(2.0).wrap(),
        ))
        .child(
            Button::<H>::new("profile-retry", "Retry")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ROTATE_CCW)
                .on_press(|h, _| h.profile_reload_name())
                .build(p, t),
        )
}

/// `ProfileIdentity`.
fn identity<H: ProfileHost>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.profile_page();
    if matches!(st.name, Some(Err(_))) {
        return identity_failed::<H>(look);
    }
    let name = st.name();
    let accent = p.status(Tone::Accent);
    let avatar =
        el().a11y_hidden().size(52.0, 52.0).radius(26.0).fill(accent.surface).items_center().justify_center().child(
            text(name.map(profile_initials).unwrap_or_default())
                .font(rune::TextStyle { weight: 600.0, ..t.large_strong })
                .color(p.accent_text),
        );
    let heading = if st.editing {
        let field = input_submitting::<H>(
            PROFILE_NAME_INPUT_KEY,
            "Profile name",
            &st.draft,
            draft_access::<H>,
            "",
            (false, false),
            Focus { focused: st.draft_focused, set: |h, on| h.profile_page_mut().draft_focused = on },
            Some(|host: &mut H, tx: &mut Tx| submit_name(host, tx)),
            p,
            t,
        );
        row()
            .key("profile-name-form")
            .min_w(0.0)
            .max_w(448.0)
            .items_center()
            .gap(6.0)
            .on_key_preview(|h: &mut H, event, tx| {
                if event.key != Key::Escape {
                    return false;
                }
                cancel_editing(h, tx);
                true
            })
            .child(field.grow(1.0).min_w(0.0))
            .child(
                Button::<H>::new(PROFILE_NAME_SAVE_KEY, "Save profile name")
                    .variant(Variant::Transparent)
                    .icon(&lucide::CHECK)
                    .icon_only()
                    .disabled(st.draft.text.trim().is_empty())
                    .on_press(|host: &mut H, tx: &mut Tx| submit_name(host, tx))
                    .build(p, t),
            )
            .child(
                Button::<H>::new(PROFILE_NAME_CANCEL_KEY, "Cancel editing profile name")
                    .variant(Variant::Transparent)
                    .icon(&lucide::X)
                    .icon_only()
                    .on_press(|host: &mut H, tx: &mut Tx| cancel_editing(host, tx))
                    .build(p, t),
            )
    } else {
        let mut line = row().min_w(0.0).items_center().gap(6.0).child(
            text(name.unwrap_or("Loading profile…").to_owned())
                .key(PROFILE_NAME_KEY)
                .role("heading")
                .level(2)
                .font(t.heading1)
                .color(p.text)
                .truncate()
                .min_w(0.0),
        );
        if name.is_some() {
            line = line.child(
                Button::<H>::new(PROFILE_NAME_EDIT_KEY, "Edit profile name")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::PENCIL)
                    .icon_size(14.0)
                    .icon_only()
                    .on_press(|h, tx| {
                        let st = h.profile_page_mut();
                        st.draft = TextEdit::new(st.name().unwrap_or_default());
                        st.editing = true;
                        tx.focus_when_shown(PROFILE_NAME_INPUT_KEY, tx.focus_visible());
                    })
                    .build(p, t),
            );
        }
        line
    };
    row()
        .key("profile-identity")
        .role("region")
        .label("Local profile")
        .min_h(96.0)
        .items_center()
        .gap(16.0)
        .py(20.0)
        .child(avatar)
        .child(
            col().min_w(0.0).grow(1.0).child(heading).child(
                row()
                    .mt(4.0)
                    .items_center()
                    .gap(6.0)
                    .child(icon(&lucide::LAPTOP, 14.0).color(p.text2).a11y_hidden())
                    .child(text("Only on this device").font(t.small).color(p.text2)),
            ),
        )
}

fn heat_fills(p: &aiden_ui::Pal) -> [Color; 5] {
    [p.control.alpha(p.control.a * 0.55), p.accent.alpha(0.2), p.accent.alpha(0.4), p.accent.alpha(0.65), p.accent]
}

/// `ActivityHeatmap`.
fn activity_heatmap(summary: &UsageSummary, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let calendar = build_activity_calendar(summary);
    let fills = heat_fills(p);
    let fill = |level: u8| fills.get(usize::from(level)).copied().unwrap_or(p.accent);
    let active_days = count(summary.totals.active_days);
    let pitch = CELL + CELL_GAP;
    let grid_w = calendar.week_count as f32 * pitch - CELL_GAP;
    // The weekday names share the rows (`grid-rows-7`), so a row is as tall as their line.
    let day_h = t.mini.line_height.max(CELL);
    let day_pitch = day_h + CELL_GAP;

    let mut months = el().h(16.0).w(grid_w).mb(4.0).a11y_hidden();
    let mut previous: Option<usize> = None;
    for month in &calendar.months {
        // Each label is compared with the one before it, shown or not.
        if previous.is_none_or(|week| month.week_index - week >= 3) {
            months = months.child(
                text(month.label.clone())
                    .font(t.mini)
                    .color(p.text3)
                    .nowrap()
                    .absolute(month.week_index as f32 * pitch, 0.0),
            );
        }
        previous = Some(month.week_index);
    }
    let mut weekdays = el().w(26.0).h(7.0 * day_pitch - CELL_GAP).a11y_hidden();
    for (day, label) in [(1.0, "Mon"), (3.0, "Wed"), (5.0, "Fri")] {
        weekdays = weekdays.child(text(label).font(t.mini).color(p.text3).absolute(0.0, day * day_pitch));
    }
    let mut weeks = row().gap(CELL_GAP).a11y_hidden();
    for week in calendar.cells.chunks(7) {
        let mut column = col().gap(day_pitch - CELL);
        for cell in week {
            let square = el().size(CELL, CELL).radius(2.0);
            column = column.child(if cell.in_range {
                square.fill(fill(cell.level)).help(activity_description(cell))
            } else {
                square
            });
        }
        weeks = weeks.child(column);
    }
    let chart = col()
        .key("profile-activity-chart")
        .role("img")
        .label(format!(
            "{active_days} active days and {} model requests from {} through {}",
            count(summary.totals.requests),
            date_label(&summary.start_date),
            date_label(&summary.end_date)
        ))
        .w_full()
        .min_w(0.0)
        .pb(4.0)
        .scroll_x()
        // A sideways scroller lays its children in a row: the two lines are one child.
        .child(
            col()
                .w((grid_w + 34.0).max(280.0))
                .child(row().pl(34.0).child(months))
                .child(row().gap(8.0).child(weekdays).child(weeks)),
        );

    let mut table = col().key("profile-activity-table").role("table").label("Daily model activity");
    let active: Vec<&ActivityCell> =
        calendar.cells.iter().filter(|cell| cell.in_range && cell.requests > 0.0).collect();
    if active.is_empty() {
        table = table.child(text("No model activity in this date range."));
    }
    for cell in active {
        table = table.child(row().role("row").child(text(activity_description(cell)).role("cell")));
    }

    let mut legend = row()
        .mt(12.0)
        .items_center()
        .justify_end()
        .gap(6.0)
        .a11y_hidden()
        .child(text("Less").font(t.small).color(p.text3));
    for level in fills {
        legend = legend.child(el().size(10.0, 10.0).radius(2.0).fill(level));
    }
    legend = legend.child(text("More").font(t.small).color(p.text3));

    col()
        .key("profile-activity")
        .role("region")
        .label("Model activity")
        .w_full()
        .min_w(0.0)
        .py(24.0)
        .child(
            row()
                .mb(16.0)
                .items_end()
                .justify_between()
                .gap(8.0)
                .child(section_title(
                    "Model activity",
                    "Every model call counts, including local and unmetered requests.",
                    look,
                ))
                .child(text(format!("{active_days} active days")).font(t.small).color(p.text2).nowrap()),
        )
        .child(chart)
        .child(sr_only(table))
        .child(legend)
}

struct Metric {
    label: &'static str,
    value: String,
    detail: Option<String>,
}

fn days(value: f64) -> &'static str {
    if value == 1.0 { "day" } else { "days" }
}

/// `section[aria-label="Usage summary"]`: four figures in a row, two by two when narrow.
fn usage_summary(summary: &UsageSummary, narrow: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let totals = &summary.totals;
    let metrics = [
        Metric {
            label: "Reported tokens",
            value: compact_number(totals.tokens.total),
            detail: (totals.unmetered_requests > 0.0)
                .then(|| format!("{} unmetered requests", compact_number(totals.unmetered_requests))),
        },
        Metric { label: "Requests", value: compact_number(totals.requests), detail: None },
        Metric {
            label: "Current streak",
            value: format!("{}", totals.current_streak),
            detail: Some(days(totals.current_streak).to_owned()),
        },
        Metric {
            label: "Active days",
            value: compact_number(totals.active_days),
            detail: Some(format!("Best streak {} {}", totals.longest_streak, days(totals.longest_streak))),
        },
    ];
    let columns = if narrow { 2 } else { 4 };
    let mut section = col().key("profile-summary").role("region").label("Usage summary").w_full().py(24.0);
    for (line, group) in metrics.chunks(columns).enumerate() {
        let mut cells = row().w_full();
        for (index, metric) in group.iter().enumerate() {
            let (px, py) = if narrow { (16.0, 16.0) } else { (20.0, 4.0) };
            let last = !narrow && index + 1 == group.len();
            let mut cell = col()
                .w(0.0)
                .grow(1.0)
                .min_w(0.0)
                .pl(if index == 0 { 0.0 } else { px })
                .pr(if last { 0.0 } else { px })
                .py(py)
                .child(
                    text(metric.label.to_uppercase())
                        .label(metric.label)
                        .font(rune::TextStyle { tracking: t.small_strong.size * 0.045, ..t.small_strong })
                        .color(p.text2)
                        .truncate(),
                )
                .child(text(metric.value.clone()).font(t.heading1).color(p.text).mt(4.0));
            if let Some(detail) = &metric.detail {
                cell = cell.child(text(detail.clone()).font(t.small).color(p.text3).mt(2.0));
            }
            let left = if index > 0 { 1.0 } else { 0.0 };
            let top = if line > 0 { 1.0 } else { 0.0 };
            cells = cells.child(cell.border_sides([top, 0.0, 0.0, left], p.separator));
        }
        section = section.child(cells);
    }
    section
}

/// `TokenMix`.
fn token_mix(tokens: &UsageTokens, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let items = build_token_mix(tokens);
    let total: f64 = items.iter().map(|item| item.value).sum();
    let mut section = col()
        .key("profile-token-mix")
        .role("region")
        .label("Token mix")
        .min_w(0.0)
        .py(24.0)
        .child(section_title("Token mix", "Provider-reported tokens only.", look).mb(16.0));
    if total == 0.0 {
        return section.child(leading_empty_state(
            "No reported tokens yet",
            "Local and unsupported models still appear in requests and activity.",
            look,
        ));
    }
    let inks = [p.accent, p.accent.alpha(0.7), p.accent.alpha(0.45), p.accent.alpha(0.25)];
    let mut whole =
        row().a11y_hidden().w_full().h(8.0).mb(20.0).clip_rounded(4.0).fill(p.control.alpha(p.control.a * 0.5));
    let mut list = col().gap(16.0);
    for (item, ink) in items.iter().zip(inks) {
        let share = (item.value / total) as f32;
        whole = whole.child(el().h(8.0).w_frac(share).fill(ink));
        list = list.child(
            col()
                .child(
                    row()
                        .mb(6.0)
                        .items_center()
                        .justify_between()
                        .gap(16.0)
                        .child(
                            row()
                                .min_w(0.0)
                                .items_center()
                                .gap(8.0)
                                .child(el().size(8.0, 8.0).radius(4.0).fill(ink).a11y_hidden())
                                .child(text(item.label).font(t.regular).color(p.text).truncate().min_w(0.0)),
                        )
                        .child(
                            text(format!("{} · {:.1}%", compact_number(item.value), share * 100.0))
                                .font(t.small)
                                .color(p.text2)
                                .nowrap(),
                        ),
                )
                .child(bar(share, 4.0, ink, p.control.alpha(p.control.a * 0.55))),
        );
    }
    section = section.child(whole).child(list);
    if tokens.reasoning > 0.0 {
        section = section.child(
            text(format!("{} reasoning tokens are included in Output.", compact_number(tokens.reasoning)))
                .font(t.small)
                .color(p.text3)
                .mt(20.0)
                .wrap(),
        );
    }
    section
}

/// `modelScoreLabel`.
fn score_label(model: &UsageModelSummary, metric: UsageScoreMetric) -> String {
    match metric {
        UsageScoreMetric::Requests => {
            format!("{} {}", count(model.requests), if model.requests == 1.0 { "request" } else { "requests" })
        }
        UsageScoreMetric::Tokens if model.tokens.total > 0.0 => {
            format!("{} tokens", compact_number(model.tokens.total))
        }
        UsageScoreMetric::Tokens if model.unmetered_requests > 0.0 => "Unmetered".to_owned(),
        UsageScoreMetric::Tokens => "0 tokens".to_owned(),
        UsageScoreMetric::Cost => format_tracked_usd(model.hosted_cost_usd),
    }
}

/// `ModelScoreboard`.
fn model_scoreboard<H: ProfileHost>(host: &H, summary: &UsageSummary, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.profile_page();
    let metric = st.metric.0;
    let ranked = rank_usage_models(&summary.models, metric);
    let visible = ranked.get(..10).unwrap_or(&ranked);
    let maximum = visible.iter().map(|model| usage_model_score(model, metric)).fold(0.0, f64::max);

    let mut choose = row().child(
        select_trigger::<H>(
            PROFILE_METRIC_KEY,
            "Rank models by",
            st.metric.label(),
            st.metric_open,
            (SelectSize::Small, false),
            |h| {
                let st = h.profile_page_mut();
                st.metric_open = !st.metric_open;
                st.metric_highlight = None;
            },
            p,
            t,
        )
        .min_w(108.0),
    );
    if st.metric_open {
        let entries: Vec<MenuEntry> = ScoreMetric::ALL
            .iter()
            .map(|(id, label, value)| MenuEntry::Option { item: MenuItem::new(id, label), checked: *value == metric })
            .collect();
        choose = choose.child(menu::<H>(
            &format!("{PROFILE_METRIC_KEY}-menu"),
            PROFILE_METRIC_KEY,
            &entries,
            st.metric_highlight,
            MenuHandlers {
                select: Rc::new(|h: &mut H, id: &str, _tx: &mut Tx| {
                    let st = h.profile_page_mut();
                    st.metric_open = false;
                    if let Some((_, _, metric)) = ScoreMetric::ALL.iter().find(|(value, _, _)| *value == id) {
                        st.metric = ScoreMetric(*metric);
                    }
                }),
                highlight: Rc::new(|h: &mut H, index| h.profile_page_mut().metric_highlight = index),
                dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.profile_page_mut().metric_open = false),
            },
            &look.m,
            p,
            t,
        ));
    }
    let mut section = col().key("profile-scoreboard").role("region").label("Top models").min_w(0.0).py(24.0).child(
        row()
            .mb(16.0)
            .items_start()
            .justify_between()
            .gap(12.0)
            .child(section_title("Top models", "Private rankings from this device.", look))
            .child(choose),
    );
    if visible.is_empty() {
        let (title, description) = if metric == UsageScoreMetric::Cost {
            ("No tracked model costs", "Local and unpriced calls are not ranked by cost.")
        } else {
            ("No model calls yet", "Your private rankings will begin with the next request.")
        };
        return section.child(leading_empty_state(title, description, look));
    }
    let mut list = col().role("list").gap(16.0);
    for (index, model) in visible.iter().enumerate() {
        let share = if maximum > 0.0 { (usage_model_score(model, metric) / maximum) as f32 } else { 0.0 };
        let place = format!("{}{}", model.provider_label, if model.local { " · Local" } else { " · Hosted" });
        let title = row()
            .items_start()
            .justify_between()
            .gap(12.0)
            .child(
                col()
                    .min_w(0.0)
                    .child(
                        text(model.model_label.clone())
                            .font(rune::TextStyle { weight: 500.0, ..t.regular })
                            .color(p.text)
                            .truncate()
                            .help(model.model_label.clone()),
                    )
                    .child(text(place.clone()).font(t.small).color(p.text3).truncate().help(place)),
            )
            .child(text(score_label(model, metric)).font(t.small).color(p.text2).nowrap().pt(2.0));
        list =
            list.child(
                row()
                    .key(format!("profile-model-{index}"))
                    .role("listitem")
                    .gap(10.0)
                    .child(
                        row()
                            .w(22.0)
                            .pt(2.0)
                            .justify_end()
                            .a11y_hidden()
                            .child(text((index + 1).to_string()).font(t.regular).color(p.text3)),
                    )
                    .child(
                        row()
                            .min_w(0.0)
                            .grow(1.0)
                            .items_start()
                            .gap(8.0)
                            .child(el().mt(2.0).child(host.profile_provider_mark(model, 16.0, look)))
                            .child(col().min_w(0.0).grow(1.0).child(title).child(
                                bar(share, 4.0, p.accent.alpha(0.7), p.control.alpha(p.control.a * 0.55)).mt(8.0),
                            )),
                    ),
            );
    }
    section = section.child(list);
    if ranked.len() > visible.len() {
        section = section.child(
            text(format!("Showing 10 of {} models", count(ranked.len() as f64)))
                .font(t.small)
                .color(p.text3)
                .mt(16.0)
                .pl(30.0),
        );
    }
    section
}

/// The coverage and cost lines under the figures.
fn footer(summary: &UsageSummary, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let totals = &summary.totals;
    let coverage = if totals.requests == 0.0 {
        "Tracking begins with your next model call.".to_owned()
    } else {
        format!(
            "{}% of requests reported token usage.",
            (totals.reported_token_requests / totals.requests * 100.0).round()
        )
    };
    let mut cost = if totals.costed_requests > 0.0 {
        format!("Tracked hosted cost {}", format_tracked_usd(totals.hosted_cost_usd))
    } else {
        "No tracked hosted cost".to_owned()
    };
    if totals.unpriced_hosted_requests > 0.0 {
        cost.push_str(&format!(" · Cost unavailable for {} hosted requests", count(totals.unpriced_hosted_requests)));
    }
    if totals.local_requests > 0.0 {
        cost.push_str(&format!(" · {} local excluded from cost", count(totals.local_requests)));
    }
    row()
        .key("profile-footer")
        .role("contentinfo")
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .py(20.0)
        .child(text(coverage).font(t.small).color(p.text2))
        .child(text(cost).font(t.small).color(p.text3).wrap())
}

fn usage_content<H: ProfileHost>(host: &H, summary: &UsageSummary, narrow: bool, look: &Look) -> El {
    let p = &look.p;
    let mix = token_mix(&summary.totals.tokens, look);
    let scoreboard = model_scoreboard(host, summary, look);
    let lower = if narrow {
        col().w_full().child(mix).child(separator(p)).child(scoreboard)
    } else {
        row()
            .w_full()
            .child(mix.grow(1.0).w(0.0).pr(24.0))
            .child(scoreboard.grow(1.0).w(0.0).pl(24.0).border_sides([0.0, 0.0, 0.0, 1.0], p.separator))
    };
    col()
        .w_full()
        .child(activity_heatmap(summary, look))
        .child(separator(p))
        .child(usage_summary(summary, narrow, look))
        .child(separator(p))
        .child(lower)
        .child(separator(p))
        .child(footer(summary, look))
}

fn usage_failed<H: ProfileHost>(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    col()
        .key("profile-usage-unavailable")
        .role("alert")
        .min_h(288.0)
        .items_center()
        .justify_center()
        .child(
            empty_state(
                "Usage profile unavailable",
                Some("Your local history is safe. Try loading it again.".to_owned()),
                None,
                true,
                p,
                t,
            )
            .py(0.0),
        )
        .child(
            Button::<H>::new("profile-usage-retry", "Try again")
                .icon(&lucide::ROTATE_CCW)
                .on_press(|h, _| h.profile_reload_usage())
                .build(p, t)
                .mt(16.0),
        )
}

/// "Share" where the system has a share menu, else "Save".
fn share_verb<H: ProfileHost>(host: &H) -> &'static str {
    if host.profile_native_share() { "Share" } else { "Save" }
}

fn open_share(h: &mut dyn ProfileHost) {
    let st = h.profile_page();
    let (Some(name), Some(summary)) = (st.name(), st.summary()) else { return };
    let (name, mut summary) = (h.profile_fold_label(name), summary.clone());
    for model in &mut summary.models {
        model.model_label = h.profile_fold_label(&model.model_label);
        model.provider_label = h.profile_fold_label(&model.provider_label);
    }
    let st = h.profile_page_mut();
    st.share = Some(ProfileShareSnapshot { name, summary });
    st.share_dialog.open = true;
    st.share_dialog.opener = Some(PROFILE_SHARE_KEY.to_owned());
}

fn close_share(h: &mut dyn ProfileHost) {
    let st = h.profile_page_mut();
    st.share_dialog.open = false;
    st.share = None;
}

/// The header band: the title, the snapshot button and the date range.
fn toolbar<H: ProfileHost>(host: &H, frame: ProfileFrame, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.profile_page();
    let verb = share_verb(host);
    let share_name = format!("{verb} profile snapshot");
    let mut share = Button::<H>::new(PROFILE_SHARE_KEY, verb)
        .aria_label(share_name.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::SHARE_2)
        .disabled(st.name().is_none() || st.summary().is_none())
        .on_press(|h, _| open_share(h));
    if frame.width - frame.left_pad - frame.right_pad <= NARROW_TOOLBAR {
        share = share.icon_only();
    }
    let mut range = row().child(
        select_trigger::<H>(
            PROFILE_RANGE_KEY,
            "Usage date range",
            usage_range_label(st.range()),
            st.range_open,
            (SelectSize::Small, false),
            |h| {
                let st = h.profile_page_mut();
                st.range_open = !st.range_open;
                st.range_highlight = None;
            },
            p,
            t,
        )
        .w(112.0),
    );
    if st.range_open {
        let entries: Vec<MenuEntry> = USAGE_RANGE_LABELS
            .iter()
            .map(|(id, label)| MenuEntry::Option { item: MenuItem::new(id, label), checked: *id == st.range() })
            .collect();
        range = range.child(menu::<H>(
            &format!("{PROFILE_RANGE_KEY}-menu"),
            PROFILE_RANGE_KEY,
            &entries,
            st.range_highlight,
            MenuHandlers {
                select: Rc::new(|h: &mut H, id: &str, _tx: &mut Tx| {
                    let st = h.profile_page_mut();
                    st.range_open = false;
                    id.clone_into(&mut st.range);
                    h.profile_reload_usage();
                }),
                highlight: Rc::new(|h: &mut H, index| h.profile_page_mut().range_highlight = index),
                dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.profile_page_mut().range_open = false),
            },
            &look.m,
            p,
            t,
        ));
    }
    row()
        .key("profile-toolbar")
        .role("banner")
        .w_full()
        .h(frame.header_h)
        .items_center()
        .gap(12.0)
        .pl(frame.left_pad)
        .pr(frame.right_pad)
        .child(
            row().grow(1.0).min_w(0.0).child(
                text("Profile").role("heading").level(1).font(t.strong_plain).color(p.text).truncate().min_w(0.0),
            ),
        )
        .child(row().items_center().gap(6.0).child(share.build(p, t).help(share_name)).child(range))
        .window_drag()
}

/// `ProfileView`.
pub fn profile_view<H: ProfileHost>(host: &H, frame: ProfileFrame, look: &Look) -> El {
    let st = host.profile_page();
    let content_w = frame.width.min(980.0) - 48.0;
    let usage = match &st.usage {
        Some(Ok(summary)) => usage_content(host, summary, content_w <= NARROW_CONTENT, look),
        Some(Err(_)) => usage_failed::<H>(look),
        None => col()
            .key("profile-usage-loading")
            .role("status")
            .label("Loading usage profile")
            .py(32.0)
            .child(text("Loading usage…").font(look.t.small).color(look.p.text2)),
    };
    let content = row().w_full().justify_center().child(
        col()
            .key("profile-content")
            .w_full()
            .max_w(980.0)
            .px(24.0)
            .pb(32.0)
            .child(identity(host, look))
            .child(separator(&look.p))
            .child(usage),
    );
    col()
        .key(PROFILE_VIEW_KEY)
        .role("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(toolbar(host, frame, look))
        .child(edge_faded(&look.p, scroll_area("profile-scroll", content).min_h(0.0)))
}

/// The snapshot dialog, when it is open.
pub fn profile_overlay<H: ProfileHost>(host: &H, frame: ProfileFrame, look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let st = host.profile_page();
    let snapshot = st.share.as_ref().filter(|_| st.share_dialog.open)?;
    let verb = share_verb(host);
    let preparing = st.share_dialog.busy;
    let body = col()
        .w_full()
        .items_center()
        .child(
            el().radius(RADII.dialog)
                .clip_rounded(RADII.dialog)
                .child(profile_share_card(&snapshot.name, &snapshot.summary, PREVIEW_WIDTH, p)),
        )
        .child(
            text("The 3:4 PNG includes your name and aggregate usage only—never prompts, chats, workspaces, or file paths.")
                .font(t.small)
                .color(p.text2)
                .align(rune::Align::Center)
                .mt(16.0)
                .max_w(448.0)
                .wrap(),
        );
    let title = format!("{verb} profile");
    let description =
        format!("Preview and {} a PNG containing your name and aggregate model usage.", verb.to_lowercase());
    let confirm = if preparing { "Preparing…".to_owned() } else { format!("{verb}…") };
    let footer = dialog_footer::<H>(
        DialogActions {
            key: PROFILE_SHARE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(&confirm),
            confirm_hidden: false,
            confirm_disabled: preparing,
            confirm_destructive: false,
            on_cancel: Box::new(|h, tx| {
                close_share(h);
                tx.focus(PROFILE_SHARE_KEY, tx.focus_visible());
            }),
            on_confirm: Box::new(|h, tx| h.profile_share_snapshot(tx)),
        },
        &st.share_dialog,
        p,
        t,
    );
    Some(dialog::<H>(
        DialogFrame {
            key: PROFILE_SHARE_DIALOG_KEY,
            title: &title,
            description: Some(&description),
            size: DialogSize::Large,
            layer: DialogLayer::default(),
            viewport: frame.viewport,
        },
        &st.share_dialog,
        body,
        Some(footer),
        |h, _tx| close_share(h),
        &look.m,
        p,
        t,
    ))
}
