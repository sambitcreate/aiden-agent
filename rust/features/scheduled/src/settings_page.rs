//! Settings → Scheduled tasks page (`renderer/components/settings/scheduled-tasks-settings.tsx`).

use std::rc::Rc;

use aiden_schedule::trigger::format_scheduled_task_trigger_label;
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, MenuEntry, MenuHandlers, MenuItem, alert_dialog, dialog_footer, info_hint,
    menu,
};
use aiden_ui::components::save_banner::{DISMISS_LABEL, SaveBanner, settings_save_banner};
use aiden_ui::components::settings::{
    Chrome, FieldLayout, field, field_rows, field_set, field_with, opened_by_itself, settings_disclosure,
};
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::host::{
    KeepAwakeStatusView, ScheduledLook, ScheduledSettingChange, ScheduledSettingsHost, ScheduledSettingsPageState,
};
use crate::task_view::format_one_shot_schedule;

/// `KEEP_AWAKE_REASON_KINDS` with `REASON_LABELS`, in order (the labels live in
/// `aiden-keep-awake`; this constant keeps the page's order visible).
pub const KEEP_AWAKE_REASONS: [(&str, &str, &str); 7] = [
    ("chat", "chat working", "chats working"),
    ("job", "background job running", "background jobs running"),
    ("check", "check running", "checks running"),
    ("goal", "goal being checked", "goals being checked"),
    ("usage-limit", "usage limit ending soon", "usage limits ending soon"),
    ("check-back", "check-back due soon", "check-backs due soon"),
    ("wake-up", "Bot wake-up due soon", "Bot wake-ups due soon"),
];

/// `keepAwakeStatusLine`: the live line under the Settings row, or `None` where the host can't
/// keep itself awake.
pub fn keep_awake_status_line(status: &KeepAwakeStatusView) -> Option<String> {
    // The TS legacy counters ride on top of `counts` for this page only.
    let mut counts = status.counts.clone();
    if status.active_chats > 0 {
        *counts.entry("chat".to_owned()).or_default() += status.active_chats;
    }
    if status.active_tasks > 0 {
        *counts.entry("job".to_owned()).or_default() += status.active_tasks;
    }
    aiden_keep_awake::keep_awake_status_line(&aiden_keep_awake::KeepAwakeStatus {
        supported: status.supported,
        enabled: status.enabled,
        holding: status.holding,
        paused_while_idle: status.paused_while_idle,
        counts,
    })
}

/// The Default timezone input.
pub const TIMEZONE_KEY: &str = "sched-default-timezone";
/// The card with what a new task starts as.
pub const NEW_TASK_DEFAULTS_KEY: &str = "scheduled-new-task-defaults";
const MODE_SELECT: &str = "sched-default-mode";
const PERMISSION_SELECT: &str = "sched-default-permission";

fn timezone_access<H: ScheduledSettingsHost>(h: &mut H) -> &mut TextEdit {
    &mut h.scheduled_settings_state_mut().timezone_edit
}

/// `commitTimezone`: save a changed zone, and say so when there is none to save.
fn commit_timezone<H: ScheduledSettingsHost>(h: &mut H) {
    let st = h.scheduled_settings_state_mut();
    let next = st.timezone_edit.text.trim().to_owned();
    st.timezone_empty = next.is_empty();
    if !next.is_empty() && next != st.settings.default_timezone {
        ScheduledSettingChange::Timezone(next).save(h);
    }
}

fn timezone_focus<H: ScheduledSettingsHost>(h: &mut H, on: bool) {
    let was = h.scheduled_settings_state().timezone_focused;
    h.scheduled_settings_state_mut().timezone_focused = on;
    if was && !on {
        commit_timezone(h);
    }
}

#[allow(clippy::too_many_arguments, reason = "one Select")]
fn small_select<H: ScheduledSettingsHost>(
    key: &'static str,
    aria: &str,
    value: &str,
    options: &[(&str, &str)],
    disabled: bool,
    host: &H,
    choose: fn(&mut H, &str),
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_settings_state();
    let open = st.open_select == Some(key);
    let label = options.iter().find(|(v, _)| *v == value).map_or("", |(_, l)| *l);
    let mut control = row().justify_end().child(select_trigger::<H>(
        key,
        aria,
        label,
        open,
        (SelectSize::Small, disabled),
        move |h| {
            let st = h.scheduled_settings_state_mut();
            st.open_select = if st.open_select == Some(key) { None } else { Some(key) };
            st.menu_highlight = None;
        },
        p,
        t,
    ));
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|(v, l)| MenuEntry::Option { item: MenuItem::new(v, l), checked: *v == value })
            .collect();
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            st.menu_highlight,
            MenuHandlers {
                select: Rc::new(move |h: &mut H, id: &str, _tx: &mut Tx| {
                    h.scheduled_settings_state_mut().open_select = None;
                    choose(h, id);
                }),
                highlight: Rc::new(|h: &mut H, row| h.scheduled_settings_state_mut().menu_highlight = row),
                dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_settings_state_mut().open_select = None),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

fn trailing_switch<H: ScheduledSettingsHost>(
    key: &str,
    label: &str,
    on: bool,
    disabled: bool,
    toggle: impl Fn(&mut H) + 'static,
    p: &aiden_ui::Pal,
) -> El {
    let s = switch::<H>(key, label, on, toggle, p);
    if disabled { s.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { s }
}

/// The New task defaults card (`scheduled-tasks-settings.tsx:129-181`). It opens by itself while new
/// tasks may change things or the connector list did not load.
fn new_task_defaults<H: ScheduledSettingsHost>(
    st: &ScheduledSettingsPageState,
    rows: Vec<El>,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let saved = &st.settings;
    let mode = if saved.default_mode == ScheduledTaskMode::Script { "Run script" } else { "Ask Aiden" };
    let full = saved.default_permission == ScheduledTaskPermission::Full;
    let typed = st.timezone_edit.text.trim();
    let timezone = if typed.is_empty() { saved.default_timezone.as_str() } else { typed };
    let mut summary = format!("{mode} · {}", if full { "Full" } else { "Read-only" });
    if !timezone.is_empty() {
        summary = format!("{summary} · {timezone}");
    }
    let opens = st.mcp_unavailable || full;
    let card = settings_disclosure(
        NEW_TASK_DEFAULTS_KEY,
        "New task defaults",
        Some(&summary),
        None,
        st.defaults_fold.is_open(opens, false),
        col().w_full().children(field_rows(rows, p)),
        move |h: &mut H| {
            h.scheduled_settings_state_mut().defaults_fold.toggle(opens, false);
        },
        Chrome::Settings,
        p,
        t,
    );
    if !opens {
        return card;
    }
    card.child(opened_by_itself(NEW_TASK_DEFAULTS_KEY, |h: &mut H| {
        h.scheduled_settings_state_mut().defaults_fold.sync_default(true, false);
    }))
}

/// Render Settings → Scheduled tasks.
pub fn page<H: ScheduledSettingsHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_settings_state();
    let val = &st.settings;
    let authoritative_error = st.error.is_some();
    let disabled = st.loading || st.saving || authoritative_error;
    let red = p.status(Tone::Red);

    let mut root = col().key("scheduled-settings-page").w_full();

    if authoritative_error {
        root = root.child(
            row()
                .key("scheduled-settings-error")
                .role("alert")
                .mb(28.0)
                .padding(12.0)
                .radius(RADII.card)
                .fill(red.surface)
                .items_center()
                .justify_between()
                .gap(16.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text("Scheduled task settings are unavailable").font(t.strong).color(red.ink))
                        .child(
                            text("Aiden could not load the authoritative state. Retry before changing settings.")
                                .font(t.small)
                                .color(red.ink)
                                .mt(2.0)
                                .wrap(),
                        ),
                )
                .child(
                    Button::<H>::new("scheduled-settings-retry", "Retry")
                        .size(Size::Small)
                        .on_press(|h, _| h.scheduled_settings_retry())
                        .build(p, t),
                ),
        );
    }

    if let Some(failed) = &st.save_error {
        let change = failed.change.clone();
        root = root.child(settings_save_banner(
            "scheduled-settings-save-banner",
            &SaveBanner {
                title: aiden_settings_core::DEFAULT_SAVE_ERROR_TITLE,
                error: &failed.message,
                can_retry: true,
                retrying: st.saving,
                mb: 28.0,
                dismiss_label: DISMISS_LABEL,
            },
            move |h: &mut H, _tx| change.clone().save(h),
            |h: &mut H, _tx| h.scheduled_settings_state_mut().save_error = None,
            p,
            t,
        ));
    }

    let enabled = val.enabled;
    let default_notify = val.default_notify;
    let keep_awake = val.keep_awake_while_working;
    let check_backs = val.chat_check_backs;
    let mcp_on = val.default_permission == ScheduledTaskPermission::Full && val.default_mcp_enabled;
    let mcp_count = st.enabled_mcp_count;
    let mcp_text = if st.mcp_unavailable {
        "Connectors unavailable".to_owned()
    } else if mcp_count == 0 {
        "No enabled connectors".to_owned()
    } else {
        format!("{mcp_count} enabled {}", if mcp_count == 1 { "connector" } else { "connectors" })
    };
    let mode_value = if val.default_mode == ScheduledTaskMode::Script { "script" } else { "llm" };
    let permission_value = if val.default_permission == ScheduledTaskPermission::Full { "full" } else { "read-only" };

    let timezone_input = input::<H>(
        TIMEZONE_KEY,
        "Default timezone",
        &st.timezone_edit,
        timezone_access::<H>,
        "America/New_York",
        (st.timezone_empty, disabled),
        Focus { focused: st.timezone_focused, set: timezone_focus::<H> },
        p,
        t,
    )
    .min_w(180.0)
    .w_full()
    .on_key(|h: &mut H, key: &rune::KeyEvent, _tx: &mut Tx| {
        if key.key == rune::Key::Enter {
            commit_timezone(h);
            return true;
        }
        false
    });
    let mut timezone_control = col().w_full().gap(4.0).child(timezone_input);
    let typed = st.timezone_edit.text.trim();
    if st.timezone_empty && typed.is_empty() {
        timezone_control = timezone_control.child(
            text("Enter an IANA timezone such as America/New_York.")
                .key("sched-timezone-feedback")
                .role("alert")
                .font(t.small)
                .color(red.ink)
                .wrap(),
        );
    } else if !typed.is_empty() && typed != val.default_timezone {
        timezone_control =
            timezone_control.child(text("Press Enter or leave the field to save.").font(t.small).color(p.text3).wrap());
    }

    let background = vec![field(
        "sched-enable-row",
        "Enable scheduled tasks",
        Some("Pause or resume every automatic task without deleting its schedule."),
        trailing_switch::<H>(
            "sched-enable",
            "Enable scheduled tasks",
            enabled,
            disabled,
            move |h| ScheduledSettingChange::Enabled(!enabled).save(h),
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    let defaults = vec![
        field(
            "sched-mode-row",
            "Default task mode",
            Some("Used when Aiden creates a new task."),
            small_select::<H>(
                MODE_SELECT,
                "Default scheduled task mode",
                mode_value,
                &[("llm", "Ask Aiden"), ("script", "Run script")],
                disabled,
                host,
                |h, v| {
                    ScheduledSettingChange::Mode(if v == "script" {
                        ScheduledTaskMode::Script
                    } else {
                        ScheduledTaskMode::Llm
                    })
                    .save(h);
                },
                look,
            ),
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "sched-permission-row",
            "Default permission",
            Some("Read-only can inspect context. Full can edit files and run commands without asking."),
            small_select::<H>(
                PERMISSION_SELECT,
                "Default scheduled task permission",
                permission_value,
                &[("read-only", "Read-only"), ("full", "Full")],
                disabled,
                host,
                |h, v| {
                    ScheduledSettingChange::Permission(if v == "full" {
                        ScheduledTaskPermission::Full
                    } else {
                        ScheduledTaskPermission::ReadOnly
                    })
                    .save(h);
                },
                look,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "sched-default-mcp-row",
            "Default connector access",
            Some("Preselect every currently enabled connector for new Full Ask Aiden tasks."),
            col()
                .items_end()
                .gap(4.0)
                .child(trailing_switch::<H>(
                    "sched-default-mcp",
                    "Enable connector access for new scheduled tasks",
                    mcp_on,
                    disabled || st.mcp_unavailable || mcp_count == 0,
                    move |h| ScheduledSettingChange::DefaultMcp(!mcp_on).save(h),
                    p,
                ))
                .child(text(mcp_text).key("sched-default-mcp-count").font(t.small).color(if st.mcp_unavailable {
                    red.ink
                } else {
                    p.text3
                })),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "sched-notify-row",
            "Notifications",
            Some("Notify after non-silent task runs."),
            trailing_switch::<H>(
                "sched-default-notify",
                "Notify for new scheduled tasks",
                default_notify,
                disabled,
                move |h| ScheduledSettingChange::DefaultNotify(!default_notify).save(h),
                p,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "sched-timezone-row",
            "Default timezone",
            Some("An IANA timezone such as America/New_York."),
            timezone_control,
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "sched-scripts-row",
            "Script folders",
            Some("Workspace scripts take precedence over global scripts with the same file name."),
            col()
                .key("sched-script-folders")
                .w_full()
                .radius(RADII.control)
                .fill(p.well)
                .px(12.0)
                .py(8.0)
                .child(text("<workspace>/.aiden/scripts/").font(t.code).color(p.text2))
                .child(text("~/.aiden/scripts/").font(t.code).color(p.text2)),
            FieldLayout::Vertical,
            Chrome::Settings,
            p,
            t,
        ),
    ];
    root = root
        .child(field_set("scheduled-background", "Background execution", None, background, Chrome::Settings, p, t))
        .child(new_task_defaults::<H>(st, defaults, look));

    let mut away = Vec::new();
    if st.keep_awake.supported {
        let mut description = col().max_w(544.0).gap(4.0).child(
            text("Stops idle sleep while a chat answers or a build, test or check runs, and, when plugged in, for the hour before a check-back or Bot wake-up is due. After 4 hours with nobody at the computer it lets go, except for a check-back or wake-up that is due. The display can still sleep, and closing a laptop's lid still puts it to sleep.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
        if let Some(line) = keep_awake_status_line(&st.keep_awake) {
            description = description.child(
                text(line)
                    .key("sched-keep-awake-status")
                    .live_region(rune::LiveRegion::Polite)
                    .font(t.small)
                    .color(p.text3)
                    .wrap(),
            );
        }
        away.push(
            row()
                .key("sched-keep-awake-row")
                .role("group")
                .label("Keep this computer awake while Aiden works")
                .w_full()
                .items_center()
                .gap(16.0)
                .px(16.0)
                .py(12.0)
                .min_h(56.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Keep this computer awake while Aiden works")
                                .font(t.strong_plain)
                                .color(p.text)
                                .wrap(),
                        )
                        .child(description),
                )
                .child(trailing_switch::<H>(
                    "sched-keep-awake",
                    "Keep this computer awake while Aiden works",
                    keep_awake,
                    disabled,
                    move |h| ScheduledSettingChange::KeepAwake(!keep_awake).save(h),
                    p,
                )),
        );
    }
    if st.keep_awake.supported && keep_awake {
        let for_routines = val.keep_awake_for_bot_routines;
        away.push(field(
            "sched-keep-awake-bot-routines-row",
            "Keep awake for upcoming Bot routines",
            Some("When plugged in, hold idle sleep within an hour of a scheduled Bot routine so recurring briefings run on time."),
            trailing_switch::<H>(
                "sched-keep-awake-bot-routines",
                "Keep awake for upcoming Bot routines",
                for_routines,
                disabled,
                move |h| ScheduledSettingChange::KeepAwakeForBotRoutines(!for_routines).save(h),
                p,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    let check_backs_hint = info_hint(
        "sched-check-backs-hint",
        (
            "chat check-backs",
            "Aiden can look again later (such as checking a deploy in 20 minutes) and post its note in the chat.",
        ),
        &st.open_hint,
        |h: &mut H| &mut h.scheduled_settings_state_mut().open_hint,
        &look.m,
        p,
        t,
    );
    away.push(field_with(
        "sched-check-backs-row",
        "Let chats check back later",
        Some(check_backs_hint),
        Some("Allow chats to schedule follow-up checks. Turning this off cancels pending check-backs."),
        trailing_switch::<H>(
            "sched-check-backs",
            "Let chats check back later",
            check_backs,
            disabled,
            move |h| ScheduledSettingChange::CheckBacks(!check_backs).save(h),
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));
    root = root.child(field_set("scheduled-away", "While you're away", None, away, Chrome::Settings, p, t));

    let mut current = Vec::new();
    if st.tasks_error {
        current.push(
            el().key("sched-tasks-error")
                .padding(16.0)
                .child(text("Current tasks could not be loaded.").font(t.small).color(p.text2)),
        );
    } else if st.tasks.is_empty() {
        current.push(
            row()
                .key("sched-tasks-empty")
                .items_center()
                .gap(12.0)
                .padding(16.0)
                .child(icon(&aiden_icons::lucide::CLOCK_3, 16.0).color(p.text3).a11y_hidden())
                .child(text("No scheduled tasks yet.").font(t.small).color(p.text2)),
        );
    } else {
        for (index, task) in st.tasks.iter().take(6).enumerate() {
            if index > 0 {
                current.push(el().role("separator").h(1.0).mx(16.0).fill(p.separator));
            }
            let dot = if matches!(task.last_result, Some(ScheduledRunResult::Error | ScheduledRunResult::Blocked)) {
                red.ink
            } else if task.enabled {
                p.status(Tone::Green).ink
            } else {
                p.text3
            };
            let subtitle = if task.enabled {
                match (&task.trigger, task.run_at) {
                    (Some(trigger), _) => format_scheduled_task_trigger_label(trigger),
                    // A one-shot has no cron to show.
                    (None, Some(at)) => format_one_shot_schedule(at, &task.timezone),
                    (None, None) => task.cron.clone(),
                }
            } else {
                "Paused".to_owned()
            };
            let id = task.id.clone();
            current.push(
                row()
                    .key(format!("sched-task-{}", task.id))
                    .items_center()
                    .gap(12.0)
                    .px(16.0)
                    .py(12.0)
                    .child(el().size(8.0, 8.0).circle().fill(dot).a11y_hidden())
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(task.name.clone()).font(t.strong).color(p.text).truncate())
                            .child(text(subtitle).font(t.small).color(p.text3).truncate().mt(2.0)),
                    )
                    .child(
                        Button::<H>::new(format!("sched-manage-{}", task.id), format!("Manage {}", task.name))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .icon(&aiden_icons::lucide::EXTERNAL_LINK)
                            .icon_only()
                            .on_press(|h, _| h.scheduled_settings_open_tasks_view())
                            .build(p, t),
                    )
                    .child(
                        Button::<H>::new(format!("sched-delete-{}", task.id), format!("Delete {}", task.name))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .icon(&aiden_icons::lucide::TRASH_2)
                            .icon_only()
                            .disabled(authoritative_error)
                            .on_press(move |h, _| {
                                let st = h.scheduled_settings_state_mut();
                                st.removing_task_id = Some(id.clone());
                                st.remove_dialog.open = true;
                            })
                            .build(p, t),
                    ),
            );
        }
    }
    root = root.child(field_set("scheduled-current", "Current tasks", None, current, Chrome::Settings, p, t));
    root
}

/// The task whose removal the page asks about, while that task exists.
#[must_use]
pub fn removing_task(state: &ScheduledSettingsPageState) -> Option<&ScheduledTask> {
    let id = state.removing_task_id.as_ref()?;
    state.tasks.iter().find(|task| &task.id == id)
}

fn close_removal<H: ScheduledSettingsHost>(h: &mut H) {
    let st = h.scheduled_settings_state_mut();
    st.removing_task_id = None;
    st.remove_dialog.error = None;
}

/// The Current tasks delete confirmation, mounted above the window by the desktop.
pub fn overlays<H: ScheduledSettingsHost>(host: &H, look: &ScheduledLook) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_settings_state();
    let Some(task) = removing_task(st) else {
        return Vec::new();
    };
    let description = format!("“{}” and its run history will be removed.", task.name);
    let id = task.id.clone();
    let footer = dialog_footer(
        DialogActions {
            key: "sched-settings-delete",
            cancel_label: None,
            confirm_label: Some(st.remove_dialog.confirm_label("Delete", "Deleting…")),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| close_removal(h)),
            on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| {
                h.scheduled_settings_state_mut().remove_dialog.error = None;
                match h.scheduled_settings_delete_task(id.clone()) {
                    Ok(()) => close_removal(h),
                    Err(error) => {
                        let why = if error.is_empty() { "Please try again." } else { &error };
                        let failure = format!("Couldn’t delete this scheduled task: {why}");
                        h.scheduled_settings_state_mut().remove_dialog.confirm_failed(&failure);
                    }
                }
            }),
        },
        &st.remove_dialog,
        p,
        t,
    );
    vec![alert_dialog(
        AlertFrame {
            key: "sched-settings-delete-dialog",
            title: "Delete this scheduled task?",
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &st.remove_dialog,
        None,
        footer,
        |h: &mut H, _tx: &mut Tx| close_removal(h),
        &look.m,
        p,
        t,
    )]
}
