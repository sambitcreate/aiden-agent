//! The editor's form: the task, when it runs, what runs it, and what it may do.

use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, input_submitting, textarea};
use aiden_ui::components::settings::{Chrome, FieldLayout, field_set};
use aiden_ui::pal::Tone;
use rune::{El, col, el, icon, row, text};

use super::connected::{connector_fields, link_fields};
use super::controls::{
    Opt, name_access, name_focus, opt, prompt_access, prompt_focus, red_callout, row_field, script_access,
    script_focus, select_control, small,
};
use super::mcp_event::mcp_event_fields;
use super::review::editor_submit;
use super::schedule::{expiry_fields, preview_for, schedule_fields};
use super::validation::Expiry;
use super::watch::watch_fields;
use super::{
    APP_DEFAULT_PROVIDER, EditorAction, EditorSelect, MAX_MCP_SERVERS, NO_WORKSPACE, ScheduledEditorState,
    usable_providers,
};
use crate::host::{ScheduledLook, ScheduledViewHost, ScheduledViewState};
use crate::task_view::{
    ScheduleCadenceKind, scheduled_task_mcp_server_choices, scheduled_task_provider_guardrail,
    scheduled_task_provider_model_options,
};

fn model_names<'a>(
    st: &'a ScheduledViewState,
    provider: &str,
) -> Option<&'a std::collections::HashMap<String, String>> {
    st.model_names.get(provider)
}

/// The model's label as the chat model picker shows it (`resolveModelDisplay`).
pub fn model_label(st: &ScheduledViewState, provider: &str, model: &str) -> String {
    let info = model_names(st, provider)
        .and_then(|names| names.get(model))
        .map(|name| aiden_provider_prefs::types::ModelInfo { name: Some(name.clone()), ..Default::default() });
    let display = aiden_provider_prefs::model_display::resolve_model_display(model, info.as_ref());
    match display.format {
        Some(format) => format!("{} {format}", display.label),
        None => display.label,
    }
}

fn provider_logo_el(slug: &str, look: &ScheduledLook) -> Option<El> {
    aiden_ui::components::marks::provider_icon(slug, 16.0, &look.p)
        .map(|e| e.key(format!("provider-icon-{slug}")).a11y_hidden())
}

pub(super) fn edit_form<H: ScheduledViewHost>(host: &H, ed: &ScheduledEditorState, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let now_ms = host.scheduled_now_ms();
    let d = ed.effective();
    let (schedule, _) = ed.effective_schedule();
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let trigger = d.trigger.clone().flatten();
    let full = d.permission == Some(ScheduledTaskPermission::Full);
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let owned = ed.assistant_owned;
    let preview = preview_for(host, &d);
    let mut body = col().key("sched-editor-form").w_full().gap(20.0);
    if let Some(err) = &ed.save_error {
        body = body.child(red_callout(err, look).role("alert").label(err.clone()));
    }

    // What should Aiden do?
    let mut what = vec![row_field(
        "sched-editor-name-field",
        "Name",
        Some("A short label for the task and its dedicated chat."),
        input_submitting::<H>(
            "sched-editor-name",
            "Name",
            &ed.name,
            name_access::<H>,
            "Daily repository brief",
            (false, false),
            Focus { focused: ed.focused == Some("name"), set: name_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    )];
    let mode_control = if owned {
        text("Ask Aiden · locked by the approved automation").font(t.small_strong).color(p.text)
    } else {
        let mode_button = |key: &str, label: &str, mode: ScheduledTaskMode| {
            let on = d.mode.unwrap_or(ScheduledTaskMode::Llm) == mode;
            Button::<H>::new(key, label)
                .size(Size::Small)
                .variant(if on { Variant::Filled } else { Variant::Transparent })
                .pressed(on)
                .on_press(move |h, _| h.scheduled_editor_action(EditorAction::SetMode(mode)))
                .build(p, t)
                .grow(1.0)
                .w(0.0)
        };
        row()
            .key("sched-editor-mode")
            .radius(RADII.control)
            .fill(p.control)
            .padding(2.0)
            .w(200.0)
            .child(mode_button("sched-editor-mode-llm", "Ask Aiden", ScheduledTaskMode::Llm))
            .child(mode_button("sched-editor-mode-script", "Run script", ScheduledTaskMode::Script))
    };
    what.push(row_field(
        "sched-editor-mode-field",
        "Mode",
        Some("Ask Aiden with a prompt or run a local script without a model."),
        mode_control,
        FieldLayout::Trailing,
        look,
    ));
    if llm {
        what.push(row_field(
            "sched-editor-prompt-field",
            "Prompt",
            Some("Each run is self-contained and is written to this task's dedicated chat."),
            textarea::<H>(
                "sched-editor-prompt",
                "Prompt",
                &ed.prompt,
                prompt_access::<H>,
                "Summarize unread Git changes and highlight anything risky.",
                (false, false),
                Density::Default,
                Focus { focused: ed.focused == Some("prompt"), set: prompt_focus::<H> },
                p,
                t,
            )
            .min_h(112.0)
            .w_full(),
            FieldLayout::Vertical,
            look,
        ));
    } else {
        let mut script_body = col().w_full().child(input_submitting::<H>(
            "sched-editor-script",
            "Script",
            &ed.script,
            script_access::<H>,
            "daily-report.sh",
            (false, false),
            Focus { focused: ed.focused == Some("script"), set: script_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ));
        if ed.scripts.is_empty() {
            script_body = script_body.child(
                small("No scripts found for this workspace. Add one under .aiden/scripts first.", p.text3, look)
                    .mt(8.0),
            );
        } else {
            script_body =
                script_body.child(small(format!("Available: {}", ed.scripts.join(", ")), p.text3, look).mt(8.0));
        }
        what.push(row_field(
            "sched-editor-script-field",
            "Script",
            Some("Choose a file from the workspace or global .aiden/scripts folder."),
            script_body,
            FieldLayout::Vertical,
            look,
        ));
    }
    body = body.child(field_set("sched-editor-what", "What should Aiden do?", None, what, Chrome::Default, p, t));

    // When should it run?
    let mut when = Vec::new();
    if llm {
        let kind = match &trigger {
            Some(ScheduledTaskTrigger::Watch { .. }) => "watch",
            Some(ScheduledTaskTrigger::Webhook { .. }) => "webhook",
            Some(ScheduledTaskTrigger::Connector { .. }) => "connector",
            Some(ScheduledTaskTrigger::McpEvent { .. }) => "mcp_event",
            None => "schedule",
        };
        let desc = match kind {
            "watch" => {
                "Aiden checks on its own and runs the task only when something changed. A check never uses a model."
            }
            "webhook" => {
                "Another app or service calls the task's private link, and what it sends reaches Aiden as data."
            }
            "connector" => {
                "Aiden checks a mailbox or calendar on its own and runs the task when something new arrives. A check never uses a model."
            }
            "mcp_event" => "A connected MCP server pushes a notification or resource update to trigger this task.",
            _ => "Runs at the times you choose.",
        };
        let options = vec![
            opt("schedule", "On a schedule"),
            opt("watch", "When something changes"),
            opt("webhook", "When its link is called"),
            opt("connector", "When a connected app has news"),
            opt("mcp_event", "MCP push event"),
        ];
        when.push(row_field(
            "sched-editor-when-field",
            "When",
            Some(desc),
            select_control::<H>(ed, EditorSelect::When, kind, "", &options, owned, look),
            FieldLayout::Split,
            look,
        ));
    }
    match &trigger {
        Some(t @ ScheduledTaskTrigger::Watch { .. }) => when.extend(watch_fields::<H>(ed, t, full, now_ms, look)),
        Some(t @ ScheduledTaskTrigger::Connector { .. }) => when.extend(connector_fields::<H>(ed, t, look)),
        Some(t @ ScheduledTaskTrigger::Webhook { .. }) => when.extend(link_fields::<H>(ed, t, look)),
        Some(t @ ScheduledTaskTrigger::McpEvent { .. }) => {
            when.extend(mcp_event_fields::<H>(ed, t, &st.mcp_servers, look));
        }
        None => when.extend(schedule_fields(host, ed, &d, &schedule, &preview, look)),
    }
    // A one-shot needs no end, but one it already has still applies: show it so it can be cleared.
    let once = trigger.is_none() && schedule.cadence == ScheduleCadenceKind::Once;
    if !once || ed.expiry(now_ms) != Expiry::Unset {
        when.extend(expiry_fields::<H>(ed, now_ms, look));
    }
    body = body.child(field_set("sched-editor-when-set", "When should it run?", None, when, Chrome::Default, p, t));

    // Run context
    let usable = usable_providers(st);
    let pinned = usable.iter().find(|pr| Some(pr.id.as_str()) == d.provider_id.as_deref()).copied();
    let mut context = Vec::new();
    if llm {
        let mut options = vec![opt(APP_DEFAULT_PROVIDER, "App default (follows your selection)")];
        for provider in &usable {
            let mut o = opt(provider.id.clone(), provider.label.clone());
            o.icon = aiden_icons::provider_logo(&provider.id).map(|l| &l.icon);
            options.push(o);
        }
        let value = d.provider_id.clone().unwrap_or_else(|| APP_DEFAULT_PROVIDER.to_owned());
        let mut control = row().w_full().min_w(0.0).items_center().gap(8.0);
        if let Some(logo) = pinned.and_then(|pr| provider_logo_el(&pr.id, look)) {
            control = control.child(logo);
        }
        control =
            control.child(select_control::<H>(ed, EditorSelect::Provider, &value, "", &options, owned, look).grow(1.0));
        let mut column = col().w_full().min_w(0.0).child(control);
        let last = st.last_provider_id.as_deref();
        if let Some(warning) = scheduled_task_provider_guardrail(
            d.mode.unwrap_or(ScheduledTaskMode::Llm),
            d.provider_id.as_deref(),
            last,
            Some(&st.providers),
        ) {
            column = column.child(
                row()
                    .key("sched-editor-provider-warning")
                    .role("status")
                    .mt(8.0)
                    .radius(RADII.control)
                    .fill(p.status(Tone::Warning).surface)
                    .px(10.0)
                    .py(6.0)
                    .min_w(0.0)
                    .child(text(warning).font(t.small).color(p.status(Tone::Warning).ink).wrap().grow(1.0).min_w(0.0)),
            );
        }
        context.push(row_field("sched-editor-provider-field", "Provider", None, column, FieldLayout::Split, look));
    }
    if let Some(provider) = pinned {
        let options = scheduled_task_provider_model_options(
            provider,
            st.hidden_models.as_ref(),
            d.model.as_deref(),
            st.live_selection.as_ref().map(|s| s.model.as_str()),
        );
        let logo = aiden_icons::provider_logo(&provider.id).map(|l| &l.icon);
        let opts: Vec<Opt> = options
            .models
            .iter()
            .map(|m| Opt { value: m.clone(), label: model_label(st, &provider.id, m), icon: logo, disabled: false })
            .collect();
        let mut control = row().w_full().min_w(0.0).items_center().gap(8.0);
        if let Some(l) = provider_logo_el(&provider.id, look) {
            control = control.child(l);
        }
        control = control.child(
            select_control::<H>(
                ed,
                EditorSelect::Model,
                options.model.as_deref().unwrap_or(""),
                "",
                &opts,
                owned,
                look,
            )
            .grow(1.0),
        );
        context.push(row_field("sched-editor-model-field", "Model", None, control, FieldLayout::Split, look));
    }
    if !context.is_empty() {
        body = body.child(field_set("sched-editor-context", "Run context", None, context, Chrome::Default, p, t));
    }

    // Access and notifications
    let mut access = Vec::new();
    if let Some(title) = &ed.posts_in_chat_title {
        access.push(row_field(
            "sched-editor-posts-in",
            &format!("Posts in {title}"),
            Some(ed.posts_in_error.as_deref().unwrap_or(
                "Each run’s prompt and answer land in that chat. Use its own chat to keep runs in a chat of their own.",
            )),
            Button::<H>::new("sched-editor-own-chat", "Use its own chat")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|h, _| {
                    let result = h.scheduled_use_own_chat();
                    if let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() {
                        match result {
                            Ok(()) => ed.posts_in_chat_title = None,
                            Err(e) => ed.posts_in_error = Some(e),
                        }
                    }
                })
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ));
    }
    let mut ws_options = vec![opt(NO_WORKSPACE, "No workspace")];
    for w in st.workspaces.iter().filter(|w| !w.no_workspace || Some(&w.id) == d.workspace_id.as_ref()) {
        ws_options.push(opt(w.id.clone(), w.name.clone()));
    }
    access.push(row_field(
        "sched-editor-workspace-field",
        "Workspace",
        Some("Paths are always re-resolved by Aiden when the task runs."),
        select_control::<H>(
            ed,
            EditorSelect::Workspace,
            d.workspace_id.as_deref().unwrap_or(NO_WORKSPACE),
            "",
            &ws_options,
            owned,
            look,
        ),
        FieldLayout::Split,
        look,
    ));
    if llm {
        access.push(row_field(
            "sched-editor-permission-field",
            "Permission",
            Some("Read-only can inspect context. Full can edit files and run commands without asking."),
            select_control::<H>(
                ed,
                EditorSelect::Permission,
                if full { "full" } else { "read-only" },
                "",
                &[opt("read-only", "Read-only"), opt("full", "Full")],
                owned,
                look,
            ),
            FieldLayout::Split,
            look,
        ));
        let web = d.web_search_enabled.unwrap_or(false);
        let mut web_switch = switch::<H>(
            "sched-editor-web-search",
            "Allow Web Search for this scheduled task",
            web,
            move |h| {
                h.scheduled_editor_action(EditorAction::SetWebSearch(!web));
            },
            p,
        );
        if owned {
            web_switch = web_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        access.push(row_field(
            "sched-editor-web-search-field",
            "Web Search",
            Some("Allow this task to search the public web unattended. Search queries may include task context."),
            web_switch,
            FieldLayout::Trailing,
            look,
        ));
        let mcp_body = if st.mcp_unavailable {
            red_callout("Connectors could not be loaded. Retry from Settings before granting connector access.", look)
        } else if choices.visible_mcp_servers.is_empty() {
            small(
                "No connectors are enabled. Connect one in Settings → Skills & Connectors → Connectors.",
                p.text3,
                look,
            )
        } else {
            let mut list = col()
                .key("sched-editor-mcp-list")
                .role("list")
                .w_full()
                .max_h(192.0)
                .radius(RADII.control)
                .fill(p.background)
                .clip_rounded(RADII.control)
                .scroll(rune::ScrollSpec::default());
            for (i, server) in choices.visible_mcp_servers.iter().enumerate() {
                if i > 0 {
                    list = list.child(el().h(1.0).w_full().fill(p.separator));
                }
                let on = selected.contains(&server.id);
                let id = server.id.clone();
                let mut copy = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(server.name.clone()).font(t.small_strong).color(p.text).truncate());
                if !server.enabled {
                    copy = copy.child(
                        small(
                            server.unavailable_reason.clone().unwrap_or_else(|| "Disabled or removed".to_owned()),
                            p.status(Tone::Red).ink,
                            look,
                        )
                        .mt(2.0),
                    );
                }
                let mut sw = switch::<H>(
                    &format!("sched-editor-mcp-{}", server.id),
                    &format!("{} {} for this scheduled task", if on { "Remove" } else { "Allow" }, server.name),
                    on,
                    move |h| h.scheduled_editor_action(EditorAction::ToggleMcp(id.clone(), !on)),
                    p,
                );
                if owned || (!server.enabled && !on) {
                    sw = sw.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
                }
                list = list.child(
                    row()
                        .key(format!("sched-editor-mcp-row-{}", server.id))
                        .role("listitem")
                        .min_h(44.0)
                        .items_center()
                        .gap(12.0)
                        .px(12.0)
                        .py(8.0)
                        .child(copy)
                        .child(sw),
                );
            }
            list
        };
        access.push(row_field(
            "sched-editor-connectors",
            "Connectors",
            Some("Choose the exact connectors this automation may call unattended. Connector access requires Full permission."),
            mcp_body,
            FieldLayout::Vertical,
            look,
        ));
    } else {
        access.push(row_field(
            "sched-editor-permission-field",
            "Permission",
            Some("Scripts can change files or the system, so scheduled scripts always require Full access."),
            text("Full").font(t.small_strong).color(p.text),
            FieldLayout::Trailing,
            look,
        ));
    }
    if owned {
        access.push(
            col()
                .key("sched-editor-assistant-owned")
                .mx(16.0)
                .mb(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0)
                .child(small(
                    "Project, permission, and connector scope were approved with Aiden Assistant. Edit those fields through Aiden so the complete final scope can be confirmed again.",
                    p.text2,
                    look,
                )),
        );
    }
    if !owned && d.workspace_id.is_some() && !selected.is_empty() {
        access.push(
            red_callout("Choose either a workspace or connectors. Split combined work into separate tasks.", look)
                .mx(16.0)
                .mb(12.0),
        );
    }
    if selected.len() > MAX_MCP_SERVERS {
        access.push(red_callout("Choose at most 16 connectors for one scheduled task.", look).mx(16.0).mb(12.0));
    }
    if full {
        let watches_script = matches!(
            &trigger,
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. })
        );
        let message = if !llm || watches_script {
            "Scripts run unattended with Full access. Review binds this file and location. Edits take effect automatically; replacing the file requires review again.".to_owned()
        } else if !selected.is_empty() {
            format!(
                "This task may call {} selected {} unattended. Connector tools may read or change external data.",
                selected.len(),
                if selected.len() == 1 { "connector" } else { "connectors" }
            )
        } else {
            "Full tasks run edits and commands unattended. Use it only for a prompt you trust.".to_owned()
        };
        access.push(
            el().key("sched-editor-full-warning").px(16.0).pb(16.0).child(
                row()
                    .radius(RADII.card)
                    .fill(p.status(Tone::Red).surface)
                    .padding(12.0)
                    .gap(8.0)
                    .child(
                        icon(&aiden_icons::lucide::SHIELD_ALERT, 16.0)
                            .color(p.status(Tone::Red).ink)
                            .mt(2.0)
                            .a11y_hidden(),
                    )
                    .child(text(message).font(t.small).color(p.status(Tone::Red).ink).wrap().grow(1.0).min_w(0.0)),
            ),
        );
    }
    let notify = d.notify.unwrap_or(true);
    access.push(row_field(
        "sched-editor-notify-field",
        "Notify after runs",
        Some("Silent scripts never create a notification."),
        switch::<H>(
            "sched-editor-notify",
            "Notify after scheduled task runs",
            notify,
            move |h| {
                h.scheduled_editor_action(EditorAction::SetNotify(!notify));
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    ));
    body.child(field_set("sched-editor-access", "Access and notifications", None, access, Chrome::Default, p, t))
}
