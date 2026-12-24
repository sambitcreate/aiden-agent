//! port-of: renderer/lib/scheduled-task-view.test.ts

use crate::support::{MockView, click_named, has_text_containing, mount, texts};
use aiden_feature_scheduled::host::{
    ScheduledFilterTab, ScheduledViewHost, TaskLinkLogView, TaskLinkRevealView, TaskLinkStateView,
};
use aiden_feature_scheduled::task_view::{
    EditorProvider, ProviderModelOptions, ProviderModelSelection, ScheduleCadenceKind, ScheduleDraft,
    ScheduledTaskStatus, cron_from_schedule_draft, filter_scheduled_tasks, format_next_run, format_schedule,
    format_task_when, schedule_draft_from_cron, scheduled_task_provider_guardrail,
    scheduled_task_provider_model_options, scheduled_task_provider_pin, scheduled_task_status,
};
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use pretty_assertions::assert_eq;

/// TS `provider(overrides)`.
fn provider() -> EditorProvider {
    EditorProvider {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        models: vec!["gpt-5.2".to_owned(), "gpt-5.2-mini".to_owned()],
        default_model: Some("gpt-5.2".to_owned()),
        needs_key: true,
        has_key: true,
        attended_only: false,
    }
}

/// TS `task(input)`.
fn task(id: &str, name: &str) -> ScheduledTask {
    ScheduledTask {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * 1-5".to_owned(),
        timezone: "UTC".to_owned(),
        prompt: Some("Summarize changes".to_owned()),
        permission: ScheduledTaskPermission::ReadOnly,
        notify: true,
        created_at: 1,
        updated_at: 1,
        ..ScheduledTask::default()
    }
}

fn ids(tasks: Vec<&ScheduledTask>) -> Vec<&str> {
    tasks.into_iter().map(|t| t.id.as_str()).collect()
}

fn selection(provider_id: &str, model: &str) -> ProviderModelSelection {
    ProviderModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned() }
}

fn hidden(json: aiden_json::Value) -> Option<aiden_json::Value> {
    Some(json)
}

fn options(models: &[&str], model: Option<&str>) -> ProviderModelOptions {
    ProviderModelOptions { models: models.iter().map(|m| (*m).to_owned()).collect(), model: model.map(str::to_owned) }
}

/// ts: scheduled task filtering combines tab and text matches
#[test]
fn scheduled_task_filtering_combines_tab_and_text_matches() {
    let mut paused = task("paused", "Weekly review");
    paused.enabled = false;
    let mut script = task("script", "Log watcher");
    script.mode = ScheduledTaskMode::Script;
    script.prompt = None;
    script.script = Some("watch.sh".to_owned());
    let tasks = vec![task("active", "Daily brief"), paused, script];
    assert_eq!(ids(filter_scheduled_tasks(&tasks, "", ScheduledFilterTab::Active)), ["active", "script"]);
    assert_eq!(ids(filter_scheduled_tasks(&tasks, "weekly", ScheduledFilterTab::All)), ["paused"]);
    assert_eq!(ids(filter_scheduled_tasks(&tasks, "watch.sh", ScheduledFilterTab::All)), ["script"]);
}

/// ts: relative next-run labels and status stay deterministic
#[test]
fn relative_next_run_labels_and_status_stay_deterministic() {
    let now = 1_784_808_000_000; // 2026-07-23T12:00:00Z
    assert!(format_next_run(Some(now + 2 * 3_600_000), now).to_lowercase().contains("2 hours"));
    assert_eq!(format_next_run(None, now), "No next run");
    assert_eq!(scheduled_task_status(&task("a", "A")), ScheduledTaskStatus::Active);
    let mut b = task("b", "B");
    b.enabled = false;
    assert_eq!(scheduled_task_status(&b), ScheduledTaskStatus::Paused);
    let mut c = task("c", "C");
    c.last_result = Some(ScheduledRunResult::Blocked);
    assert_eq!(scheduled_task_status(&c), ScheduledTaskStatus::Error);
}

/// ts: common cron schedules are presented as human-readable cadence
#[test]
fn common_cron_schedules_are_presented_as_human_readable_cadence() {
    let local = aiden_schedule::tz::system_timezone();
    assert_eq!(format_schedule("0 9 * * *", &local), "Every day at 9:00 AM");
    assert_eq!(format_schedule("0 8 * * 1-5", &local), "Weekdays at 8:00 AM");
    assert_eq!(format_schedule("0 16 * * 5", &local), "Every Friday at 4:00 PM");
    assert_eq!(format_schedule("0 9 * * 1,3,5", &local), "Every Monday, Wednesday, and Friday at 9:00 AM");
    assert_eq!(format_schedule("*/15 * * * *", &local), "Every 15 minutes");
    assert_eq!(format_schedule("20 * * * *", &local), "Every hour at 20 minutes past");
    assert_eq!(format_schedule("0 9 1 * *", &local), "Monthly on the 1st at 9:00 AM");
    assert_eq!(format_schedule("5 0 9 * * *", &local), "Custom schedule");
}

/// ts: common schedules round-trip through human editor controls
#[test]
fn common_schedules_round_trip_through_human_editor_controls() {
    for cron in ["*/15 * * * *", "20 * * * *", "0 9 * * *", "30 8 * * 1-5", "0 16 * * 5", "45 7 12 * *"] {
        assert_eq!(cron_from_schedule_draft(&schedule_draft_from_cron(cron)), cron);
    }
}

/// ts: unusual and legacy schedules remain byte-for-byte custom until edited
#[test]
fn unusual_and_legacy_schedules_remain_byte_for_byte_custom_until_edited() {
    for cron in ["5 0 9 * * *", "0 9 * * 1,3,5", "0 9 * 1 *"] {
        let draft = schedule_draft_from_cron(cron);
        assert_eq!(draft.cadence, ScheduleCadenceKind::Custom);
        assert_eq!(cron_from_schedule_draft(&draft), cron);
    }
}

/// ts: human editor controls build bounded persisted cron expressions
#[test]
fn human_editor_controls_build_bounded_persisted_cron_expressions() {
    let base = schedule_draft_from_cron("0 9 * * *");
    let with = |f: fn(&mut ScheduleDraft)| {
        let mut d = base.clone();
        f(&mut d);
        cron_from_schedule_draft(&d)
    };
    assert_eq!(
        with(|d| {
            d.cadence = ScheduleCadenceKind::Minutes;
            d.minute_interval = 100;
        }),
        "*/59 * * * *"
    );
    assert_eq!(
        with(|d| {
            d.cadence = ScheduleCadenceKind::Weekly;
            d.time = "13:05".to_owned();
            d.weekday = 3;
        }),
        "5 13 * * 3"
    );
    assert_eq!(
        with(|d| {
            d.cadence = ScheduleCadenceKind::Monthly;
            d.month_day = 0;
        }),
        "0 9 1 * *"
    );
}

/// ts: new-task prefill pins only a usable, visible resolved model selection
#[test]
fn new_task_prefill_pins_only_a_usable_visible_resolved_model_selection() {
    let sel = selection("openai", "gpt-5.2");
    assert_eq!(scheduled_task_provider_pin(Some(&[provider()]), Some(&sel), None), Some(sel.clone()));
    let no_key = EditorProvider { has_key: false, ..provider() };
    assert_eq!(
        scheduled_task_provider_pin(Some(&[no_key]), Some(&sel), None),
        None,
        "provider without a required key is not pinned"
    );
    let missing = EditorProvider { models: vec!["gpt-5.2-mini".to_owned()], ..provider() };
    assert_eq!(
        scheduled_task_provider_pin(Some(&[missing]), Some(&sel), None),
        None,
        "a model missing from the live list is not pinned"
    );
    assert_eq!(scheduled_task_provider_pin(None, Some(&sel), None), None);
    assert_eq!(scheduled_task_provider_pin(Some(&[provider()]), Some(&selection("", "")), None), None);
    assert_eq!(scheduled_task_provider_pin(Some(&[provider()]), None, None), None);
}

/// ts: new-task prefill rejects a hidden model but accepts a visible one
#[test]
fn new_task_prefill_rejects_a_hidden_model_but_accepts_a_visible_one() {
    let map = hidden(aiden_json::json!({ "openai": ["gpt-5.2"] }));
    let sel = selection("openai", "gpt-5.2");
    let visible = selection("openai", "gpt-5.2-mini");
    assert_eq!(
        scheduled_task_provider_pin(Some(&[provider()]), Some(&sel), map.as_ref()),
        None,
        "a hidden model must never prefill a new task"
    );
    assert_eq!(
        scheduled_task_provider_pin(Some(&[provider()]), Some(&visible), map.as_ref()),
        Some(visible.clone()),
        "a visible model still prefills under the same hidden map"
    );
}

/// ts: editor model options list only visible models and prefer the pinned model
#[test]
fn editor_model_options_list_only_visible_models_and_prefer_the_pinned_model() {
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), None, None, None),
        options(&["gpt-5.2", "gpt-5.2-mini"], Some("gpt-5.2"))
    );
    let map = hidden(aiden_json::json!({ "openai": ["gpt-5.2"] }));
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), map.as_ref(), None, None),
        options(&["gpt-5.2-mini"], Some("gpt-5.2-mini"))
    );
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), None, Some("gpt-5.2-mini"), Some("gpt-5.2"))
            .model
            .as_deref(),
        Some("gpt-5.2-mini")
    );
    let mini_default = EditorProvider { default_model: Some("gpt-5.2-mini".to_owned()), ..provider() };
    assert_eq!(
        scheduled_task_provider_model_options(&mini_default, None, None, Some("gpt-5.2")).model.as_deref(),
        Some("gpt-5.2")
    );
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), None, None, Some("gpt-4o")).model.as_deref(),
        Some("gpt-5.2"),
        "an unrelated live selection falls back to the provider default"
    );
    let all = hidden(aiden_json::json!({ "openai": ["*"] }));
    assert_eq!(scheduled_task_provider_model_options(&provider(), all.as_ref(), None, None), options(&[], None));
}

/// ts: editor model options keep a pinned hidden model selected and selectable until replaced
#[test]
fn editor_model_options_keep_a_pinned_hidden_model_selected_and_selectable_until_replaced() {
    let map = hidden(aiden_json::json!({ "openai": ["gpt-5.2"] }));
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), map.as_ref(), Some("gpt-5.2"), Some("gpt-5.2-mini")),
        options(&["gpt-5.2", "gpt-5.2-mini"], Some("gpt-5.2")),
        "a hidden pinned model is reported as the selected model and prepended"
    );
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), map.as_ref(), Some("gpt-5.2"), None),
        options(&["gpt-5.2", "gpt-5.2-mini"], Some("gpt-5.2"))
    );
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), None, Some("removed-model"), Some("gpt-5.2")),
        options(&["removed-model", "gpt-5.2", "gpt-5.2-mini"], Some("removed-model")),
        "a pinned model no longer in the live list stays visible until replaced"
    );
    assert_eq!(
        scheduled_task_provider_model_options(&provider(), map.as_ref(), None, Some("gpt-5.2")).model.as_deref(),
        Some("gpt-5.2-mini"),
        "without a pinned model the visible live selection still wins"
    );
}

/// ts: provider guardrail warns only for LLM tasks without a provider or usable app default
#[test]
fn provider_guardrail_warns_only_for_llm_tasks_without_a_provider_or_usable_app_default() {
    let no_default = Some("No provider pinned. If no app default is available, this task cannot run.".to_owned());
    let llm = ScheduledTaskMode::Llm;
    let list = [provider()];
    assert_eq!(scheduled_task_provider_guardrail(llm, None, None, Some(&list)), no_default);
    assert_eq!(scheduled_task_provider_guardrail(llm, None, Some("openai"), Some(&list)), None);
    let unusable = [EditorProvider { has_key: false, ..provider() }];
    assert_eq!(
        scheduled_task_provider_guardrail(llm, None, Some("openai"), Some(&unusable)),
        no_default,
        "an app default whose provider is no longer usable cannot run"
    );
    assert_eq!(
        scheduled_task_provider_guardrail(llm, None, Some("anthropic"), Some(&list)),
        no_default,
        "an app default provider missing from the list cannot run"
    );
    assert_eq!(scheduled_task_provider_guardrail(llm, Some("openai"), None, Some(&list)), None);
    assert_eq!(scheduled_task_provider_guardrail(ScheduledTaskMode::Script, None, None, Some(&list)), None);
    assert_eq!(scheduled_task_provider_guardrail(llm, None, None, None), no_default);
}

/// ts: scheduled tasks never pin, or silently fall back to, an agent-backed provider
#[test]
fn scheduled_tasks_never_pin_or_silently_fall_back_to_an_agent_backed_provider() {
    let antigravity =
        EditorProvider { id: "antigravity".to_owned(), models: vec!["gemini-3.8-flash".to_owned()], ..provider() };
    assert_eq!(
        scheduled_task_provider_pin(
            Some(std::slice::from_ref(&antigravity)),
            Some(&selection("antigravity", "gemini-3.8-flash")),
            None
        ),
        None
    );
    // The agent-backed default is configured and works in chats; the warning says why it can't run a schedule.
    let named = [EditorProvider { label: "Google Antigravity".to_owned(), ..antigravity }];
    assert_eq!(
        scheduled_task_provider_guardrail(ScheduledTaskMode::Llm, None, Some("antigravity"), Some(&named)).as_deref(),
        Some(
            "No provider pinned, and the app default (Google Antigravity) runs only in chats you have open. Pin a provider so this task can run."
        )
    );
}

/// ts: a task that runs when something changes reads and searches by what it watches, not a cron
#[test]
fn a_task_that_runs_when_something_changes_reads_and_searches_by_what_it_watches_not_a_cron() {
    let mut watched = task("watch", "Status");
    watched.cron = String::new();
    watched.trigger = Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Url { url: "https://status.example.com/api/health?x=1".to_owned() },
        every_minutes: 15,
        every_seconds: None,
        agent_proposed: None,
    });
    let mut script = task("script-watch", "Builds");
    script.cron = String::new();
    script.permission = ScheduledTaskPermission::Full;
    script.trigger = Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Script { script: "new-builds.sh".to_owned() },
        every_minutes: 60,
        every_seconds: None,
        agent_proposed: None,
    });
    assert_eq!(format_task_when(&watched), "Every 15 min, when status.example.com/api/health changes");
    assert_eq!(format_task_when(&script), "Every hour, when new-builds.sh prints something");
    assert_eq!(format_task_when(&task("cron", "Daily")), format_schedule("0 9 * * 1-5", "UTC"));
    let both = vec![watched, script];
    assert_eq!(ids(filter_scheduled_tasks(&both, "status.example", ScheduledFilterTab::All)), ["watch"]);
}

/// rust-only: the task details' link panel shows the link state and recent calls, and Rotate
/// reveals the new link (and secret) once.
#[test]
fn the_task_details_link_panel_shows_state_calls_and_reveals_a_rotated_link_once() {
    let mut webhook = task("task-1", "New PRs");
    webhook.trigger = Some(ScheduledTaskTrigger::Webhook {
        gap_minutes: 10,
        signature_header: Some("x-signature-256".to_owned()),
        filters: None,
        dedupe_path: None,
        include_fields: None,
    });
    let host = MockView {
        state: aiden_feature_scheduled::host::ScheduledViewState { tasks: vec![webhook], ..Default::default() },
        link_state: Some(TaskLinkStateView {
            has_link: true,
            needs_new_link: false,
            listener_on: true,
            log: vec![
                TaskLinkLogView {
                    at: 1_800_000_000_000,
                    outcome: "ran".to_owned(),
                    preview: "{\n  \"action\": \"opened\"\n}".to_owned(),
                    repeats: None,
                },
                TaskLinkLogView {
                    at: 1_800_000_000_000,
                    outcome: "invalid".to_owned(),
                    preview: "{not json".to_owned(),
                    repeats: Some(1),
                },
            ],
        }),
        link_reveal: Some(TaskLinkRevealView {
            url: "http://127.0.0.1:49220/hooks/tasks/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            secret: Some("s".repeat(64)),
        }),
        ..MockView::default()
    };
    let mut h = mount(host);
    h.update(|view, _| view.scheduled_select_task(Some("task-1".to_owned())));
    h.settle();
    assert_eq!(h.state().link_state_calls, 1, "selecting a link task reads its link state");
    let shown = texts(&h).join("\n");
    assert!(shown.contains("Link"), "{shown}");
    assert!(shown.contains("Rotate link"), "{shown}");
    assert!(shown.contains("Calls run this task. The link stays private to you."), "{shown}");
    assert!(shown.contains("Recent calls"), "{shown}");
    assert!(shown.contains("Ran the task"), "{shown}");
    assert!(shown.contains("Not valid JSON, refused"), "{shown}");
    assert!(shown.contains(" · 2 calls"), "{shown}");
    assert!(shown.contains("{ \"action\": \"opened\" }"), "a call's preview is one line: {shown}");

    click_named(&mut h, "button", "Rotate link");
    assert_eq!(h.state().rotated, vec!["task-1".to_owned()]);
    let shown = texts(&h).join("\n");
    assert!(shown.contains("Copy it now: Aiden won't show it again. Rotate to get a new one."), "{shown}");
    assert!(
        shown.contains("http://127.0.0.1:49220/hooks/tasks/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        "{shown}"
    );
    assert!(shown.contains(&"s".repeat(64)), "the signing secret is shown once with the rotated link: {shown}");
    assert!(h.by_role("button", "Copy link").is_some());
    assert!(h.by_role("button", "Copy signing secret").is_some());
}

/// rust-only: a failed Rotate says why, keeps the link shown before, and a later background read
/// of the link's calls doesn't hide the reason. Choosing the task again forgets both.
#[test]
fn a_failed_rotate_keeps_its_reason_until_the_next_try() {
    let mut webhook = task("task-1", "New PRs");
    webhook.trigger = Some(ScheduledTaskTrigger::Webhook {
        gap_minutes: 10,
        signature_header: None,
        filters: None,
        dedupe_path: None,
        include_fields: None,
    });
    let host = MockView {
        state: aiden_feature_scheduled::host::ScheduledViewState { tasks: vec![webhook], ..Default::default() },
        link_state: Some(TaskLinkStateView { has_link: true, listener_on: true, ..Default::default() }),
        ..MockView::default()
    };
    let mut h = mount(host);
    h.update(|view, _| view.scheduled_select_task(Some("task-1".to_owned())));
    h.settle();
    click_named(&mut h, "button", "Rotate link");
    let link = "http://127.0.0.1:49220/hooks/tasks/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert!(texts(&h).join("\n").contains(link));

    h.update(|view, _| view.link_reveal_error = Some("Aiden couldn't save the new link.".to_owned()));
    click_named(&mut h, "button", "Rotate link");
    h.update(|view, _| view.scheduled_refresh_trigger_link_state("task-1"));
    h.settle();
    let shown = texts(&h).join("\n");
    assert!(shown.contains("Aiden couldn't save the new link."), "{shown}");
    assert!(shown.contains(link), "the link shown before still works, so it stays: {shown}");

    h.update(|view, _| view.scheduled_select_task(Some("task-1".to_owned())));
    h.settle();
    let shown = texts(&h).join("\n");
    assert!(!shown.contains("Aiden couldn't save the new link."), "{shown}");
    assert!(!shown.contains(link), "a link is shown once: {shown}");
}

/// rust-only: a link task whose signature header changed asks for a new link, and a link with
/// no listener says to turn Aiden On The Go on.
#[test]
fn the_link_panel_explains_a_changed_signature_header_and_an_off_listener() {
    let mut webhook = task("task-1", "New PRs");
    webhook.trigger = Some(ScheduledTaskTrigger::Webhook {
        gap_minutes: 5,
        signature_header: Some("x-signature-256".to_owned()),
        filters: None,
        dedupe_path: None,
        include_fields: None,
    });
    for (needs_new_link, listener_on, expected) in [
        (
            true,
            true,
            "The signature header changed. Rotate the link to get its new signing secret; until then signed calls are refused.",
        ),
        (false, false, "Turn on Aiden On The Go so calls can reach this computer."),
    ] {
        let host = MockView {
            state: aiden_feature_scheduled::host::ScheduledViewState {
                tasks: vec![webhook.clone()],
                selected_task_id: Some("task-1".to_owned()),
                link_state: Some(TaskLinkStateView { has_link: true, needs_new_link, listener_on, log: Vec::new() }),
                ..Default::default()
            },
            ..MockView::default()
        };
        let h = mount(host);
        assert!(has_text_containing(&h, expected), "{}", texts(&h).join("\n"));
        assert!(h.by_role("button", "Rotate link").is_some());
    }
}
