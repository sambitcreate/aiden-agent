//! `SubagentChips` (`renderer/components/subagent-chips.tsx`): collapsible transcript card for one
//! generation's subagents, with stacked activity marks, summary, elapsed time, per-run rows,
//! findings disclosure, follow-up action, and keyboard focus handoff across placement moves.

use std::collections::BTreeMap;

use aiden_markdown::MarkdownTheme;
use aiden_subagents::wire::{SubagentMessageReferenceV1, SubagentRole, SubagentRunSnapshot};
use aiden_theme::generated::RADII;
use aiden_transcript_core::activity::ActivityMark as CoreMark;
use aiden_transcript_core::subagent_view::{
    SubagentStatusWord, SubagentViewState, format_subagent_elapsed, longest_subagent_elapsed_label, snapshot_fields,
    subagent_activity_mark, subagent_group_count_label, subagent_group_shared_role, subagent_role_label,
    subagent_run_progress_label, subagent_snapshot_elapsed_ms, subagent_status_counts,
};
use aiden_ui::ShapeExt as _;
use aiden_ui::activity_mark::{self, ActivityMark as UiMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::{Pal, Tone};
use rune::{El, Tx, col, el, icon, row, text};

use crate::host::TranscriptHost;

const MAX_STACKED_MARKS: usize = 3;
/// Cap remembered collapsed group keys (`MAX_REMEMBERED_COLLAPSED_GROUPS`).
pub const MAX_REMEMBERED_COLLAPSED_GROUPS: usize = 200;

/// Element key for a subagent group container (`[data-subagent-group]`).
pub fn subagent_group_key(group_key: &str) -> String {
    format!("subagent-group:{group_key}")
}

/// Element key for a subagent group's collapse toggle (`[data-subagent-chip-group-toggle]`).
pub fn subagent_group_toggle_key(group_key: &str) -> String {
    format!("subagent-group-toggle:{group_key}")
}

/// Element key for a subagent run row button (`[data-subagent-chip-run-id]`).
pub fn subagent_chip_key(run_id: &str) -> String {
    format!("subagent-chip:{run_id}")
}

fn ui_mark(mark: CoreMark) -> UiMark {
    match mark {
        CoreMark::TriStep => UiMark::TriStep,
        CoreMark::QuadShuffle => UiMark::QuadShuffle,
        CoreMark::Compose => UiMark::Compose,
        CoreMark::ScanGrid => UiMark::ScanGrid,
        CoreMark::Glance => UiMark::Glance,
        CoreMark::Bounce => UiMark::Bounce,
    }
}

/// Inputs to [`view`].
pub struct SubagentChipsProps<'a> {
    pub reference: Option<&'a SubagentMessageReferenceV1>,
    pub runs: &'a [SubagentRunSnapshot],
    /// True once the launching parent turn has settled while background helpers keep working.
    pub post_turn: bool,
    /// Optional suffix distinguishing the mount slot so focus handoff can observe remounts.
    pub slot_id: &'a str,
}

struct GroupRun<'a> {
    run_id: String,
    label: String,
    role: Option<SubagentRole>,
    state: SubagentViewState,
    run: Option<&'a SubagentRunSnapshot>,
}

/// A single subagent activity mark (`SubagentMark`).
pub fn subagent_mark(
    role: Option<SubagentRole>,
    state: SubagentViewState,
    activity: Option<&str>,
    size: f32,
    theme: &MarkdownTheme,
    now_s: f64,
) -> El {
    let active = state.is_active();
    let mark = ui_mark(subagent_activity_mark(state, role, activity));
    let color = theme.pal.text.alpha(if active { 0.85 } else { 0.70 });
    activity_mark::view(MarkProps { mark, size, active, level: None }, color, theme.reduced_motion, now_s)
}

/// Up to three overlapping circular marks plus `+N` overflow (`SubagentMarkStack`).
pub fn subagent_mark_stack(
    items: &[(Option<SubagentRole>, SubagentViewState, Option<&str>)],
    theme: &MarkdownTheme,
    now_s: f64,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let shown = &items[..items.len().min(MAX_STACKED_MARKS)];
    let extra = items.len().saturating_sub(shown.len());
    let mut stack = row().items_center().a11y_hidden();
    for (idx, (role, state, activity)) in shown.iter().enumerate() {
        let mut disc = el()
            .size(20.0, 20.0)
            .radius(999.0)
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(subagent_mark(*role, *state, *activity, 13.0, theme, now_s));
        if idx > 0 {
            disc = disc.ml(-6.0);
        }
        stack = stack.child(disc);
    }
    if extra > 0 {
        let mut badge_el = el().size(20.0, 20.0).radius(999.0).fill(p.control).items_center().justify_center().child(
            text(format!("+{extra}"))
                .font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.mini })
                .color(p.text2)
                .nowrap(),
        );
        if !shown.is_empty() {
            badge_el = badge_el.ml(-6.0);
        }
        stack = stack.child(badge_el);
    }
    stack
}

/// Renders one generation's collapsible subagent card (`SubagentChips`), or `None` when empty.
pub fn view<H: TranscriptHost + 'static>(host: &H, props: SubagentChipsProps<'_>, theme: &MarkdownTheme) -> Option<El> {
    let snapshots_by_id: BTreeMap<&str, &SubagentRunSnapshot> =
        props.runs.iter().map(|r| (snapshot_fields(r).run_id, r)).collect();

    let run_ids: Vec<String> = match props.reference {
        Some(r) => r.run_ids.clone(),
        None => props.runs.iter().map(|r| snapshot_fields(r).run_id.to_owned()).collect(),
    };
    if run_ids.is_empty() {
        return None;
    }

    let group_key = props
        .reference
        .map(|r| r.generation_id.clone())
        .or_else(|| props.runs.first().map(|r| snapshot_fields(r).generation_id.to_owned()))
        .unwrap_or_else(|| run_ids[0].clone());

    let group_runs: Vec<GroupRun<'_>> = run_ids
        .iter()
        .enumerate()
        .map(|(index, run_id)| {
            let run = snapshots_by_id.get(run_id.as_str()).copied();
            let item = props
                .reference
                .and_then(|r| r.items.as_ref())
                .and_then(|items| items.get(index))
                .filter(|item| item.run_id == *run_id);
            let f = run.map(snapshot_fields);
            let label = f
                .map(|f| f.label.to_owned())
                .or_else(|| item.map(|i| i.label.clone()))
                .unwrap_or_else(|| format!("Subagent {}", index + 1));
            let role = f.map(|f| f.role).or_else(|| item.map(|i| i.role));
            let state = f
                .map(|f| f.state)
                .or_else(|| item.map(|i| SubagentViewState::from(i.state)))
                .unwrap_or(SubagentViewState::Finished);
            GroupRun { run_id: run_id.clone(), label, role, state, run }
        })
        .collect();

    let now_ms = host.now_ms() as i64;
    let now_s = host.now_ms() / 1000.0;
    let active = group_runs.iter().any(|item| item.state.is_active());
    let roles: Vec<Option<SubagentRole>> = group_runs.iter().map(|item| item.role).collect();
    let shared_role = subagent_group_shared_role(&roles);
    let count = subagent_group_count_label(group_runs.len(), shared_role);
    let attention = group_runs.iter().any(|item| item.state == SubagentViewState::NeedsAttention);
    let background_working = active
        && (props.reference.is_some() || props.post_turn)
        && group_runs
            .iter()
            .any(|item| item.state.is_active() && item.run.is_some_and(|r| snapshot_fields(r).is_background));

    let group_headline = if background_working {
        "Working in the background".to_owned()
    } else {
        format!("{} {count}", if active { "Kicked off" } else { "Ran" })
    };

    let states: Vec<SubagentViewState> = group_runs.iter().map(|item| item.state).collect();
    let summary_parts = subagent_status_counts(&states);
    let summary = summary_parts.iter().map(|(word, n)| format!("{n} {}", word.lower())).collect::<Vec<_>>().join(" · ");

    let elapsed = longest_subagent_elapsed_label(group_runs.iter().map(|item| item.run), now_ms);
    let collapsed = host.transcript_ui().collapsed_subagent_groups.contains(&group_key);

    let p = &theme.pal;
    let t = &theme.ty;
    let toggle_label = if background_working {
        format!("Working in the background: {count}. {summary}.")
    } else {
        format!("{} {count}. {summary}.", if active { "Kicked off" } else { "Ran" })
    };

    let mark_items: Vec<(Option<SubagentRole>, SubagentViewState, Option<&str>)> = group_runs
        .iter()
        .map(|item| (item.role, item.state, item.run.and_then(|r| snapshot_fields(r).activity)))
        .collect();

    let has_failed = !active && summary_parts.iter().any(|(w, _)| *w == SubagentStatusWord::Failed);
    let summary_color = if attention {
        p.status(Tone::Warning).ink
    } else if has_failed {
        p.status(Tone::Red).ink
    } else if active {
        p.status(Tone::Accent).ink
    } else {
        p.text3
    };
    let summary_row = text(&summary).font(t.mini).color(summary_color).nowrap();

    let toggle_key = subagent_group_toggle_key(&group_key);
    let toggle_key_focus = toggle_key.clone();
    let toggle_group_key = group_key.clone();
    let mut toggle = row()
        .key(toggle_key.clone())
        .role("button")
        .label(toggle_label)
        .focusable(true)
        .expanded(!collapsed)
        .w_full()
        .min_h(40.0)
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .py(4.0)
        .pr(10.0)
        .pl(4.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_fill(p.list_selection)
        .on_press(move |h: &mut H| {
            let set = &mut h.transcript_ui_mut().collapsed_subagent_groups;
            if !set.remove(&toggle_group_key) {
                if set.len() >= MAX_REMEMBERED_COLLAPSED_GROUPS
                    && let Some(oldest) = set.iter().next().cloned()
                {
                    set.remove(&oldest);
                }
                set.insert(toggle_group_key.clone());
            }
        })
        .on_focus_within_change(move |h: &mut H, within: bool, tx: &mut Tx| {
            let ui = h.transcript_ui_mut();
            if within {
                ui.focused_subagent_key = Some(toggle_key_focus.clone());
                ui.focused_subagent_ring = tx.focus_visible();
                if ui.pending_subagent_focus.as_deref() == Some(toggle_key_focus.as_str()) {
                    ui.pending_subagent_focus = None;
                }
            } else if let Some(pending) = ui.pending_subagent_focus.take() {
                let ring = ui.focused_subagent_ring;
                ui.focused_subagent_key = Some(pending.clone());
                tx.focus(pending, ring);
            } else if tx.focused().is_none() && ui.focused_subagent_key.as_deref() == Some(toggle_key_focus.as_str()) {
                let ring = ui.focused_subagent_ring;
                tx.focus(toggle_key_focus.clone(), ring);
            } else if tx.focused().is_some() && ui.focused_subagent_key.as_deref() == Some(toggle_key_focus.as_str()) {
                ui.focused_subagent_key = None;
            }
        })
        .child(subagent_mark_stack(&mark_items, theme, now_s))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(group_headline).font(t.small_strong_plain).color(p.text).nowrap())
                .child(summary_row),
        );

    if let Some(elapsed_text) = elapsed {
        toggle = toggle.child(text(elapsed_text).font(t.mini).color(p.text3).nowrap());
    }
    toggle = toggle.child(
        icon(&aiden_icons::lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden().rotate(if collapsed {
            0.0
        } else {
            std::f32::consts::PI
        }),
    );

    let visible_group = group_key.clone();
    let visible_slot = props.slot_id.to_owned();
    host.transcript_ui().drawn_subagent_cards.borrow_mut().insert(format!("{group_key}:{visible_slot}"));
    let mut section = col()
        .key(format!("{}:{}", subagent_group_key(&group_key), props.slot_id))
        // `useObserveSubagentGroup`: the composer pill reads which cards are on screen.
        .on_visible(move |h: &mut H, on: bool, _tx: &mut Tx| {
            h.subagent_group_visibility_changed(&visible_group, &visible_slot, on);
        })
        .role("group")
        .label(count)
        .w_full()
        .min_w(0.0)
        .child(toggle);

    if !collapsed {
        let mut list = col().role("list").mt(4.0).w_full().radius(RADII.card).fill(p.well).padding(4.0).gap(2.0);
        for item in &group_runs {
            list = list.child(run_row(host, item, shared_role.is_none(), &toggle_key, now_ms, now_s, p, theme));
        }
        section = section.child(list);
    }

    Some(section)
}

#[allow(clippy::too_many_arguments)]
fn run_row<H: TranscriptHost + 'static>(
    host: &H,
    item: &GroupRun<'_>,
    show_role: bool,
    toggle_key: &str,
    now_ms: i64,
    now_s: f64,
    p: &Pal,
    theme: &MarkdownTheme,
) -> El {
    let t = &theme.ty;
    let f = item.run.map(snapshot_fields);
    let activity = f.and_then(|f| f.activity);
    let raw_status = subagent_run_progress_label(item.state, activity);
    let status = if let Some(rest) = raw_status.strip_prefix("Waiting on you: ") {
        let clean =
            rest.strip_prefix("Waiting for answer: ").or_else(|| rest.strip_prefix("Waiting on you: ")).unwrap_or(rest);
        format!("Waiting on you: {clean}")
    } else {
        raw_status
    };
    let spoken_model = item.run.and_then(|r| {
        snapshot_fields(r)
            .model_selection
            .map(|_| format!(" Model {}.", aiden_transcript_core::subagent_view::subagent_model_line(r)))
    });
    let elapsed = item.run.map(|r| format_subagent_elapsed(subagent_snapshot_elapsed_ms(r, now_ms)));
    let aria_label = format!("Open {}. Status: {}.{}", item.label, status, spoken_model.as_deref().unwrap_or(""));

    let status_color = match item.state {
        SubagentViewState::Failed => p.status(Tone::Red).ink,
        SubagentViewState::TimedOut | SubagentViewState::NeedsAttention => p.status(Tone::Warning).ink,
        _ => p.text3,
    };

    let chip_key = subagent_chip_key(&item.run_id);
    let chip_key_focus = chip_key.clone();
    let fallback_toggle = toggle_key.to_owned();
    let open_run_id = item.run_id.clone();

    let mut btn = row()
        .key(chip_key)
        .role("button")
        .label(aria_label)
        .focusable(true)
        .w_full()
        .min_h(36.0)
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .px(8.0)
        .py(4.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_fill(p.list_selection)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            h.open_subagent(&open_run_id, tx);
        })
        .on_focus_within_change(move |h: &mut H, within: bool, tx: &mut Tx| {
            let ui = h.transcript_ui_mut();
            if within {
                ui.focused_subagent_key = Some(chip_key_focus.clone());
                ui.focused_subagent_ring = tx.focus_visible();
            } else if tx.focused().is_none() && ui.focused_subagent_key.as_deref() == Some(chip_key_focus.as_str()) {
                let ring = ui.focused_subagent_ring;
                // If the group collapsed, fall back to the group header toggle; otherwise keep the row.
                tx.focus(fallback_toggle.clone(), ring);
            } else if tx.focused().is_some() && ui.focused_subagent_key.as_deref() == Some(chip_key_focus.as_str()) {
                ui.focused_subagent_key = None;
            }
        })
        .child(subagent_mark(item.role, item.state, activity, 16.0, theme, now_s))
        .child(text(&item.label).font(t.small).color(p.text).grow(1.0).min_w(0.0).nowrap());

    if show_role && let Some(role_name) = subagent_role_label(item.role) {
        btn = btn.child(badge(role_name, BadgeColor::Gray, true, p, t));
    }
    btn = btn.child(text(status).font(t.mini).color(status_color).nowrap());
    if let Some(elapsed_text) = elapsed {
        btn = btn.child(text(elapsed_text).font(t.mini).color(p.text3).nowrap());
    }

    let mut li = col().role("listitem").w_full().min_w(0.0).child(btn);

    let finished = !item.state.is_active();
    // TS `SubagentRunRow`: `snapshot = run || saved`, where `saved` is read when Findings opens.
    let read = host.transcript_ui().subagent_findings_reads.get(&item.run_id);
    let saved = read.and_then(|r| r.as_deref());
    let snapshot = f.or_else(|| saved.map(snapshot_fields));
    let report = snapshot
        .and_then(|f| f.terminal_markdown.filter(|s| !s.is_empty()).or(f.latest_text.filter(|s| !s.is_empty())));
    if finished && (report.is_some() || host.subagent_follow_up_enabled()) {
        let findings_open = host.transcript_ui().open_subagent_findings.contains(&item.run_id);
        // `(snapshot?.state ?? state) === "completed" || (!snapshot && state === "finished")`.
        let completed = snapshot.map_or(item.state, |f| f.state) == SubagentViewState::Completed
            || (snapshot.is_none() && item.state == SubagentViewState::Finished);
        let findings_label = if completed { "Findings" } else { "Partial findings" };
        let findings_run_id = item.run_id.clone();
        let has_snapshot = item.run.is_some();
        let findings_toggle = row()
            .key(format!("subagent-findings-toggle:{}", item.run_id))
            .role("button")
            .label(findings_label)
            .focusable(true)
            .expanded(findings_open)
            .px(8.0)
            .py(2.0)
            .radius(RADII.control)
            .hover_fill(p.list_hover)
            .on_press(move |h: &mut H| {
                let opened = {
                    let open = &mut h.transcript_ui_mut().open_subagent_findings;
                    !open.remove(&findings_run_id) && open.insert(findings_run_id.clone())
                };
                // `readFindings`: skip when the card has the run or it was already saved;
                // an unavailable read retries on reopen.
                let saved =
                    h.transcript_ui().subagent_findings_reads.get(&findings_run_id).is_some_and(Option::is_some);
                if opened && !has_snapshot && !saved {
                    let read = h.read_subagent_findings(&findings_run_id).map(Box::new);
                    h.transcript_ui_mut().subagent_findings_reads.insert(findings_run_id.clone(), read);
                }
            })
            .child(text(findings_label).font(t.small).color(p.text2));
        li = li.child(findings_toggle);
        if findings_open {
            let body = match (report, snapshot, read) {
                (Some(report_text), _, _) => report_text.to_owned(),
                (None, Some(f), _) => f
                    .warnings
                    .first()
                    .filter(|w| !w.is_empty())
                    .cloned()
                    .unwrap_or_else(|| "This helper returned no findings.".to_owned()),
                (None, None, Some(None)) => "Couldn\u{2019}t load these findings. Reopen to try again.".to_owned(),
                (None, None, _) => "Loading findings\u{2026}".to_owned(),
            };
            li = li.child(col().px(8.0).pb(4.0).child(text(body).font(t.small).color(p.text2)));
        }
    }

    if finished && host.subagent_follow_up_enabled() {
        let follow_run_id = item.run_id.clone();
        let follow_label = item.label.clone();
        let aria = format!("Follow up with {}", item.label);
        li = li.child(
            row().px(8.0).pb(2.0).child(
                Button::new(format!("subagent-followup:{}", item.run_id), "Follow up")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .aria_label(aria)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        h.follow_up_subagent(&follow_run_id, &follow_label, tx);
                    })
                    .build(p, t),
            ),
        );
    }

    li
}

/// Returns the transcript target key for `run_id`: its row key if expanded, or its group toggle
/// key while the group is collapsed (`subagentRunTranscriptTarget`).
pub fn subagent_run_transcript_target(host: &dyn TranscriptHost, run_id: &str) -> Option<String> {
    let group_key = find_run_group_key(host, run_id)?;
    if host.transcript_ui().collapsed_subagent_groups.contains(&group_key) {
        Some(subagent_group_toggle_key(&group_key))
    } else {
        Some(subagent_chip_key(run_id))
    }
}

/// Expands `run_id`'s group if collapsed and focuses its transcript row (`revealSubagentRunInTranscript`).
pub fn reveal_subagent_run(host: &mut dyn TranscriptHost, run_id: &str, tx: &mut Tx) -> bool {
    let Some(group_key) = find_run_group_key(host, run_id) else {
        return false;
    };
    host.transcript_ui_mut().collapsed_subagent_groups.remove(&group_key);
    let target = subagent_chip_key(run_id);
    tx.scroll_into_view(target.clone());
    tx.focus(target, true);
    true
}

fn find_run_group_key(host: &dyn TranscriptHost, run_id: &str) -> Option<String> {
    let snap = host.transcript();
    if !snap.subagents_enabled {
        return None;
    }
    for run in &snap.live_subagents {
        let f = snapshot_fields(run);
        if f.run_id == run_id {
            return Some(f.generation_id.to_owned());
        }
    }
    for msg in &snap.messages {
        if let Some(reference) = aiden_transcript_core::subagent_view::parse_message_subagent_reference(msg)
            && reference.run_ids.iter().any(|id| id == run_id)
        {
            return Some(reference.generation_id);
        }
    }
    for run in &snap.background_subagents {
        let f = snapshot_fields(run);
        if f.run_id == run_id {
            return Some(f.generation_id.to_owned());
        }
    }
    None
}
