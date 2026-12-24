//! The selected task's details (`ScheduledTaskDetail`) and a link task's link panel
//! (`renderer/components/scheduled-task-link-panel.tsx`).

use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{Anim, Curve, El, Transition, col, el, icon, row, text};

use super::when::{
    build_fix_scheduled_task_prompt, format_completed_label, format_expiry_label, format_one_shot_schedule,
    format_task_when, task_detail_subtitle,
};
use super::{legacy_edit_blocked, run_task_action, status_presentation, uses_legacy_inherited_mcp};
use crate::host::{ScheduledLook, ScheduledViewHost};

fn detail_row(key: &str, glyph: &'static rune::Icon, term: &str, value: String, look: &ScheduledLook) -> El {
    detail_row_with(key, glyph, term, value, Vec::new(), look)
}

/// A fact with secondary lines under it.
fn detail_row_with(
    key: &str,
    glyph: &'static rune::Icon,
    term: &str,
    value: String,
    more: Vec<String>,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(term.to_owned()).role("term").font(t.small).color(p.text3))
        .child(text(value).role("definition").font(t.small).color(p.text).mt(2.0).wrap());
    for line in more {
        copy = copy.child(text(line).role("definition").font(t.small).color(p.text2).mt(2.0).wrap());
    }
    row()
        .key(key.to_owned())
        .items_start()
        .gap(12.0)
        .py(12.0)
        .child(icon(glyph, 16.0).color(p.text2).mt(2.0).a11y_hidden())
        .child(copy)
}

/// A task's JavaScript: its label over the code, scrolling past 144 points.
fn code_panel(key: &str, label: &str, code: &str, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    col()
        .key(key.to_owned())
        .mt(12.0)
        .radius(RADII.control)
        .fill(p.background)
        .px(12.0)
        .py(10.0)
        .child(text(label.to_owned()).font(t.small).color(p.text3))
        .child(
            col()
                .key(format!("{key}-code"))
                .mt(4.0)
                .w_full()
                .max_h(144.0)
                .scroll(rune::ScrollSpec::default())
                .child(text(code.to_owned()).font(t.small.family(t.code.family)).color(p.text).wrap()),
        )
}

/// `OUTCOME_LABELS` from `scheduled-task-link-panel.tsx`.
fn link_outcome_label(outcome: &str) -> &str {
    match outcome {
        "ran" => "Ran the task",
        "batched" => "Waiting to run",
        "duplicate" => "Repeat, ignored",
        "daily_limit" => "Over today's 48 runs",
        "dropped" => "Chat stayed busy, dropped",
        "filtered" => "Didn't match, ignored",
        "bad_signature" => "Bad signature, refused",
        "invalid" => "Not valid JSON, refused",
        "off" => "Task was off",
        other => other,
    }
}

/// `new Date(at).toLocaleString()` in the computer's timezone.
fn format_link_call_time(at_ms: i64) -> String {
    aiden_schedule::tz::format_local_datetime(at_ms, &aiden_schedule::tz::system_timezone())
}

/// `ScheduledTaskLinkPanel`: a link task's link and recent calls. The link (and a signed link's
/// secret) appears only right after Create or Rotate, once; main never hands it out again.
fn task_link_panel<H: ScheduledViewHost>(host: &H, task: &ScheduledTask, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let busy = st.busy || st.link_working;
    let has_link = st.link_state.as_ref().is_some_and(|state| state.has_link);
    let task_id = task.id.clone();
    let rotate_label = if has_link { "Rotate link" } else { "Create link" };
    let mut section = col()
        .key("sched-link-panel")
        .role("region")
        .label("Task link")
        .mt(16.0)
        .radius(RADII.control)
        .fill(p.background)
        .px(12.0)
        .py(10.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::LINK_2, 16.0).color(p.text2).a11y_hidden())
                .child(text("Link").font(t.small_strong).color(p.text).grow(1.0).min_w(0.0))
                .child(
                    Button::<H>::new("sched-link-rotate", rotate_label)
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(busy)
                        .on_press(move |h, _| h.scheduled_press_rotate_link(&task_id))
                        .build(p, t),
                ),
        );
    if let Some(reveal) = &st.link_revealed {
        let mut status = col().key("sched-link-revealed").role("status").mt(8.0).gap(8.0).w_full().child(
            text("Copy it now: Aiden won't show it again. Rotate to get a new one.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
        let url = reveal.url.clone();
        let link_font = t.small.family(t.code.family);
        status = status.child(
            row()
                .gap(8.0)
                .w_full()
                .min_w(0.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .radius(RADII.control)
                        .fill(p.well)
                        .px(8.0)
                        .py(4.0)
                        .child(text(reveal.url.clone()).font(link_font).color(p.text).truncate().min_w(0.0)),
                )
                .child(
                    Button::<H>::new("sched-link-copy", "Copy link")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::COPY)
                        .icon_only()
                        .on_press(move |_h, tx| tx.copy(url.clone()))
                        .build(p, t),
                ),
        );
        if let Some(secret) = reveal.secret.clone() {
            let copy_secret = secret.clone();
            status = status.child(
                row()
                    .gap(8.0)
                    .w_full()
                    .min_w(0.0)
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .radius(RADII.control)
                            .fill(p.well)
                            .px(8.0)
                            .py(4.0)
                            .child(text(secret).font(link_font).color(p.text).truncate().min_w(0.0)),
                    )
                    .child(
                        Button::<H>::new("sched-link-copy-secret", "Copy signing secret")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&aiden_icons::lucide::COPY)
                            .icon_only()
                            .on_press(move |_h, tx| tx.copy(copy_secret.clone()))
                            .build(p, t),
                    ),
            );
        }
        section = section.child(status);
    } else {
        let description = match &st.link_state {
            Some(state) if state.has_link => {
                if state.needs_new_link {
                    "The signature header changed. Rotate the link to get its new signing secret; until then signed calls are refused."
                } else if state.listener_on {
                    "Calls run this task. The link stays private to you."
                } else {
                    "Turn on Aiden On The Go so calls can reach this computer."
                }
            }
            _ => "Make a private link that runs this task when something calls it.",
        };
        section = section.child(text(description).font(t.small).color(p.text2).mt(4.0).wrap());
    }
    if let Some(error) = &st.link_error {
        section = section.child(
            col()
                .mt(8.0)
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(8.0)
                .child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    let log: Vec<crate::host::TaskLinkLogView> =
        st.link_state.as_ref().map(|state| state.log.iter().take(10).cloned().collect()).unwrap_or_default();
    if !log.is_empty() {
        let mut list = col()
            .key("sched-link-log")
            .role("list")
            .mt(12.0)
            .gap(4.0)
            .w_full()
            .child(text("Recent calls").font(t.small).color(p.text3));
        for (index, entry) in log.iter().enumerate() {
            let mut row_text = row()
                .key(format!("sched-link-call-{index}"))
                .role("listitem")
                .gap(0.0)
                .child(text(link_outcome_label(&entry.outcome)).font(t.small).color(p.text));
            if let Some(repeats) = entry.repeats.filter(|repeats| *repeats > 0) {
                row_text = row_text.child(text(format!(" · {} calls", repeats + 1)).font(t.small).color(p.text3));
            }
            row_text =
                row_text.child(text(format!(" · {}", format_link_call_time(entry.at))).font(t.small).color(p.text3));
            let mut item = col().w_full().min_w(0.0).child(row_text);
            if !entry.preview.is_empty() {
                // One line, its whitespace collapsed (`truncate`).
                let preview = entry.preview.split_whitespace().collect::<Vec<_>>().join(" ");
                item = item.child(text(preview).font(t.small).color(p.text3).truncate().min_w(0.0));
            }
            list = list.child(item);
        }
        section = section.child(list);
    }
    section
}

/// `ScheduledTaskDetail`.
pub(super) fn task_detail<H: ScheduledViewHost>(host: &H, task: &ScheduledTask, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let now = host.scheduled_now_ms();
    let (status_label, badge_color) = status_presentation(task);
    let busy = st.busy_task_id.is_some();
    let edit_disabled = legacy_edit_blocked(st, task);
    let edit_disabled_reason = edit_disabled.then_some(
        "Connector access could not be loaded. You can inspect and run this task, but editing is unavailable until access details load.",
    );
    let workspace_name = match &task.workspace_id {
        Some(id) => st.workspaces.iter().find(|w| &w.id == id).map_or("Unavailable workspace", |w| w.name.as_str()),
        None => "No workspace",
    };
    let subtitle = task_detail_subtitle(task, now);
    let mcp_count = task.mcp_server_ids.as_ref().map_or(0, Vec::len);
    let mut access =
        if task.permission == ScheduledTaskPermission::Full { "Full access" } else { "Read-only" }.to_owned();
    if mcp_count > 0 {
        access.push_str(&format!(" · {mcp_count} MCP {}", if mcp_count == 1 { "server" } else { "servers" }));
    }
    if uses_legacy_inherited_mcp(task) {
        access.push_str(" · All enabled connectors (legacy)");
    }
    if task.web_search_enabled {
        access.push_str(" · Web Search");
    }
    let what = if task.mode == ScheduledTaskMode::Llm { task.prompt.clone() } else { task.script.clone() };
    let id = task.id.clone();
    let action =
        |key: &str, label: &str, glyph: Option<&'static rune::Icon>, action: &'static str, variant: Variant| {
            let id = id.clone();
            let enabled = task.enabled;
            let mut b = Button::<H>::new(format!("sched-detail-{key}"), label)
                .variant(variant)
                .disabled(busy || (action == "edit" && edit_disabled))
                .on_press(move |h, _| run_task_action(h, &id, action, enabled));
            if let Some(g) = glyph {
                b = b.icon(g);
            }
            b.build(p, t).grow(1.0).w(0.0)
        };
    let link_panel =
        matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. })).then(|| task_link_panel(host, task, look));
    let mut body = col()
        .px(16.0)
        .pb(16.0)
        .child(text(task.name.clone()).role("heading").level(2).font(t.heading1).color(p.text).wrap())
        .child(text(subtitle).font(t.small).color(p.text2).mt(4.0))
        .child(
            col()
                .mt(16.0)
                .radius(RADII.control)
                .fill(p.background)
                .px(12.0)
                .py(10.0)
                .child(
                    text(if task.mode == ScheduledTaskMode::Llm { "What Aiden will do" } else { "Script" })
                        .font(t.small)
                        .color(p.text3),
                )
                .child(text(what.unwrap_or_default()).font(t.small).color(p.text).mt(4.0).wrap()),
        );
    let code = match &task.trigger {
        Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }) => {
            Some(("JS check (Codemode)", code))
        }
        Some(ScheduledTaskTrigger::McpEvent { code: Some(code), .. }) => Some(("JS event filter", code)),
        _ => None,
    };
    if let Some((label, code)) = code.filter(|(_, code)| !code.is_empty()) {
        body = body.child(code_panel("sched-detail-check", label, code, look));
    }
    if let Some(precheck) = &task.precheck {
        body = body.child(code_panel("sched-detail-precheck-code", "Zero-token JS pre-check", &precheck.code, look));
    }
    let mut times = Vec::new();
    if let Some(at) = task.run_at {
        times.push(format_one_shot_schedule(at, &task.timezone));
    }
    if let Some(at) = task.expires_at {
        times.push(format_expiry_label(at, &task.timezone));
    }
    if let Some(at) = task.completed_at {
        times.push(format_completed_label(at, &task.timezone));
    }
    let mut rows = vec![detail_row_with(
        "sched-detail-when",
        &aiden_icons::lucide::CLOCK_3,
        if task.trigger.is_some() { "When" } else { "Schedule" },
        format_task_when(task),
        times,
        look,
    )];
    if let Some(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, .. }) = &task.trigger {
        rows.push(detail_row_with(
            "sched-detail-mcp-event",
            &aiden_icons::lucide::RADIO,
            "MCP event",
            format!("{server_id} · {event}"),
            resource_uri.iter().cloned().collect(),
            look,
        ));
    }
    if task.precheck.is_some() {
        rows.push(detail_row(
            "sched-detail-precheck",
            &aiden_icons::lucide::CODE_XML,
            "Pre-check",
            "Zero-token JS check runs before waking Aiden".to_owned(),
            look,
        ));
    }
    rows.push(detail_row(
        "sched-detail-workspace",
        &aiden_icons::lucide::FOLDER,
        "Workspace",
        workspace_name.to_owned(),
        look,
    ));
    rows.push(detail_row("sched-detail-access", &aiden_icons::lucide::SHIELD_CHECK, "Access", access, look));
    rows.push(detail_row(
        "sched-detail-notify",
        &aiden_icons::lucide::BELL,
        "Notifications",
        if task.notify { "After each completed run" } else { "Off" }.to_owned(),
        look,
    ));
    let mut facts = col().key("sched-detail-facts").role("list").mt(16.0);
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            facts = facts.child(el().role("separator").h(1.0).w_full().fill(p.separator));
        }
        facts = facts.child(row);
    }
    body = body.child(facts);
    if let Some(panel) = link_panel {
        body = body.child(panel);
    }
    if task.last_error.is_some() || task.last_result == Some(ScheduledRunResult::Error) {
        let ink = p.status(Tone::Red);
        let prompt = build_fix_scheduled_task_prompt(task);
        body = body.child(
            col()
                .key("sched-detail-error")
                .mb(12.0)
                .role("alert")
                .radius(RADII.card)
                .fill(ink.surface)
                .padding(12.0)
                .gap(8.0)
                .items_start()
                .child(
                    text(task.last_error.clone().unwrap_or_else(|| "The last run failed.".to_owned()))
                        .font(t.small)
                        .color(ink.ink)
                        .wrap(),
                )
                .child(
                    Button::<H>::new("sched-detail-fix", "Fix with Aiden")
                        .aria_label(format!("Fix {} with Aiden", task.name))
                        .size(Size::Small)
                        .variant(Variant::Filled)
                        .icon(&aiden_icons::lucide::WRENCH)
                        .disabled(busy)
                        .on_press(move |h, _| h.scheduled_create_with_aiden(Some(prompt.clone())))
                        .build(p, t),
                ),
        );
    }
    body = body.child(
        col()
            .gap(8.0)
            .child(row().gap(8.0).child(action("edit", "Edit", None, "edit", Variant::Accent)).child(action(
                "run",
                "Run now",
                Some(&aiden_icons::lucide::PLAY),
                "run",
                Variant::Filled,
            )))
            .child(
                row()
                    .gap(8.0)
                    .child(action(
                        "chat",
                        "Open chat",
                        Some(&aiden_icons::lucide::MESSAGE_SQUARE),
                        "chat",
                        Variant::Filled,
                    ))
                    .child(action(
                        "toggle",
                        if task.enabled { "Pause" } else { "Resume" },
                        None,
                        "toggle",
                        Variant::Filled,
                    )),
            ),
    );
    if let Some(reason) = edit_disabled_reason {
        body = body.child(text(reason).key("sched-detail-edit-reason").font(t.small).color(p.text2).mt(8.0).wrap());
    }
    let delete_id = task.id.clone();
    body = body.child(
        Button::<H>::new("sched-detail-delete", "Delete task")
            .variant(Variant::Destructive)
            .icon(&aiden_icons::lucide::TRASH_2)
            .disabled(busy)
            .on_press(move |h, _| run_task_action(h, &delete_id, "delete", true))
            .build(p, t)
            .mt(12.0)
            .w_full(),
    );
    let detail = col()
        .key("scheduled-task-detail")
        .role("complementary")
        .label(format!("Details for {}", task.name))
        .min_w(280.0)
        .max_w(340.0)
        .w(340.0)
        .radius(RADII.card)
        .fill(p.well)
        .clip_rounded(RADII.card)
        .child(
            row()
                .items_center()
                .gap(12.0)
                .px(16.0)
                .py(12.0)
                .child(badge(status_label, badge_color, false, p, t))
                .children(task.precheck.as_ref().map(|_| badge("JS pre-check", BadgeColor::Gray, false, p, t)))
                .children(task.completed_at.map(|_| badge("Completed", BadgeColor::Gray, false, p, t)))
                .child(el().grow(1.0).min_w(0.0))
                .child(
                    Button::<H>::new("sched-detail-close", "Close task details")
                        .variant(Variant::Transparent)
                        .icon(&aiden_icons::lucide::X)
                        .icon_only()
                        .on_press(|h, _| h.scheduled_select_task(None))
                        .build(p, t),
                ),
        )
        .child(body);
    if look.m.reduced {
        // Without a transition of its own the panel would still get Rune's default fade.
        return detail.transition(Transition::none());
    }
    // `.scheduled-task-detail[data-state="open"]`: the update banner's 150 ms entrance; closing it
    // is instant.
    detail
        .transition(
            Transition::scale(look.m.popup_scale())
                .combined(Transition::offset(0.0, 4.0))
                .combined(Transition::opacity()),
        )
        .transition_motion(Anim::new(Curve::tween(0.15, aiden_ui::motion::STANDARD)), Anim::INSTANT)
}
