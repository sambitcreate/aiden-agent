//! Behavioral parity tests for `P1-SCHEDULE-UI` (`UI-21` PR #1084 + `UI-22` PR #1130).

use aiden_feature_scheduled::codemode_editor::{
    Ui21ValidationInput, codemode_interval_options, format_editor_timestamp_input, parse_editor_timestamp_ms,
    parse_optional_json_args, validate_ui21_fields,
};
use aiden_feature_scheduled::editor::{EditorAction, EditorSelect, ScheduledEditorState};
use aiden_feature_scheduled::host::{
    KeepAwakeStatusView, ScheduledBotRoutineItem, ScheduledFilterTab, ScheduledLook, ScheduledSettingsHost,
    ScheduledSettingsPageState, ScheduledViewHost, ScheduledViewState,
};
use aiden_feature_scheduled::notification_settings::{
    build_fix_bot_routine_prompt, build_fix_scheduled_task_prompt, format_expiry_label, format_one_shot_schedule,
    parse_daily_limit_text, validate_quiet_time_hhmm,
};
use aiden_feature_scheduled::task_view::{EditorMcpServer, render_scheduled_tasks_view_with_overlays};
use aiden_rune_test::Harness;
use aiden_schedule::mcp_push::McpPushEventDescriptor;
use aiden_schedule::trigger::{
    ScheduledTaskCodemodePrecheck, ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource,
};
use aiden_schedule::types::{
    ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskQuietHours, ScheduledTaskSettings,
};
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

use crate::support::{VIEWPORT, click_named, has_text, has_text_containing, is_checked, is_disabled, look};

const NOW_MS: i64 = 1_800_000_000_000;

#[derive(Default)]
struct UiEnhancementsHost {
    state: ScheduledViewState,
    saved: Vec<ScheduledTaskInput>,
    fixed_prompts: Vec<String>,
    saved_notif: Vec<(Option<ScheduledTaskQuietHours>, u32)>,
    codemode_test_calls: usize,
    codemode_test_result: Option<Result<ScheduledTaskCodemodeTestResult, String>>,
    mcp_events: Vec<McpPushEventDescriptor>,
    ran_routines: Vec<(String, String)>,
    toggled_routines: Vec<(String, String, bool)>,
    opened_bots: Vec<String>,
}

impl ScheduledViewHost for UiEnhancementsHost {
    fn scheduled_view_state(&self) -> &ScheduledViewState {
        &self.state
    }
    fn scheduled_view_state_mut(&mut self) -> &mut ScheduledViewState {
        &mut self.state
    }
    fn scheduled_create_with_aiden(&mut self, suggestion: Option<String>) {
        if let Some(prompt) = suggestion {
            self.fixed_prompts.push(prompt);
        }
    }
    fn scheduled_pause_task(&mut self, _task_id: String) {}
    fn scheduled_resume_task(&mut self, _task_id: String) {}
    fn scheduled_run_now(&mut self, _task_id: String) {}
    fn scheduled_delete_task(&mut self, _task_id: String) {}
    fn scheduled_editor_save(&mut self) {
        if let Some(ed) = self.state.editor.as_ref() {
            self.saved.push(ed.save_input());
            self.state.editor = None;
        }
    }
    fn scheduled_test_codemode(
        &mut self,
        _code: &str,
        _args: Option<&serde_json::Value>,
        _permission: ScheduledTaskPermission,
        _workspace_id: Option<&str>,
        _mcp_server_ids: Option<&[String]>,
    ) -> Result<ScheduledTaskCodemodeTestResult, String> {
        self.codemode_test_calls += 1;
        self.codemode_test_result.clone().unwrap_or_else(|| {
            Ok(ScheduledTaskCodemodeTestResult {
                ok: true,
                would_wake: false,
                wake_prompt: None,
                wake_summary: None,
                next_state: None,
                done: None,
                logs: vec!["checked ok".to_owned()],
                tool_calls: Vec::new(),
                approved_tools: vec!["read_file".to_owned()],
                digest: None,
                duration_ms: 12,
                error: None,
            })
        })
    }
    fn scheduled_list_mcp_events(&mut self, _server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
        Ok(self.mcp_events.clone())
    }
    fn scheduled_save_notification_settings(
        &mut self,
        quiet_hours: Option<ScheduledTaskQuietHours>,
        daily_limit: u32,
    ) -> Result<(), String> {
        self.saved_notif.push((quiet_hours.clone(), daily_limit));
        if let Some(s) = self.state.settings.as_mut() {
            s.quiet_hours = quiet_hours;
            s.daily_notification_limit = Some(daily_limit);
        }
        Ok(())
    }
    fn scheduled_fix_with_aiden(&mut self, prompt: String) {
        self.fixed_prompts.push(prompt);
    }
    fn scheduled_run_bot_routine(&mut self, bot_id: String, routine_id: String) {
        self.ran_routines.push((bot_id, routine_id));
    }
    fn scheduled_toggle_bot_routine(&mut self, bot_id: String, routine_id: String, enabled: bool) {
        self.toggled_routines.push((bot_id, routine_id.clone(), enabled));
        if let Some(r) = self.state.bot_routines.iter_mut().find(|r| r.routine_id == routine_id) {
            r.enabled = enabled;
        }
    }
    fn scheduled_open_bot(&mut self, bot_id: String) {
        self.opened_bots.push(bot_id);
    }
    fn scheduled_now_ms(&self) -> i64 {
        NOW_MS
    }
}

fn view(s: &UiEnhancementsHost, _cx: &mut Cx<UiEnhancementsHost>) -> El {
    render_scheduled_tasks_view_with_overlays(s, &look())
}

fn mount_host(host: UiEnhancementsHost) -> Harness<UiEnhancementsHost> {
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    h.settle();
    h
}

#[test]
fn ui21_timestamp_json_and_subminute_validation_rules() {
    let future_2h = NOW_MS + 2 * 3_600_000;
    let formatted = format_editor_timestamp_input(future_2h);
    let parsed = parse_editor_timestamp_ms(&formatted).expect("round-trip timestamp");
    assert!((parsed - future_2h).abs() < 60_000);
    assert!(parse_optional_json_args("").unwrap().is_none());
    assert!(parse_optional_json_args(r#"{"threshold":5}"#).unwrap().is_some());
    assert!(parse_optional_json_args("{bad").is_err());

    let subminute_opts = codemode_interval_options(false, 15, None);
    assert!(subminute_opts.iter().any(|(v, _, disabled)| v == "s:15" && *disabled));
    let unlocked_opts = codemode_interval_options(true, 15, None);
    assert!(unlocked_opts.iter().any(|(v, _, disabled)| v == "s:15" && !*disabled));

    let watch_input = ScheduledTaskInput {
        name: "Fast check".to_owned(),
        mode: Some(ScheduledTaskMode::Llm),
        prompt: Some("Handle wake".to_owned()),
        trigger: Some(Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code: "return null;".to_owned(), args: None },
            every_minutes: 1,
            every_seconds: Some(30),
            agent_proposed: None,
        })),
        ..ScheduledTaskInput::default()
    };
    let no_exp = Ui21ValidationInput {
        one_shot: false,
        run_at_raw: "",
        expires_at_raw: "",
        codemode_args_raw: "",
        precheck_enabled: false,
        precheck_args_raw: "",
        now_ms: NOW_MS,
    };
    assert!(!validate_ui21_fields(&watch_input, &no_exp), "sub-minute codemode requires expiresAt");

    let exp_2h = format_editor_timestamp_input(future_2h);
    let with_exp = Ui21ValidationInput { expires_at_raw: &exp_2h, ..no_exp };
    assert!(validate_ui21_fields(&watch_input, &with_exp), "sub-minute codemode valid with expiresAt within 24h");

    let exp_48h = format_editor_timestamp_input(NOW_MS + 48 * 3_600_000);
    let too_far = Ui21ValidationInput { expires_at_raw: &exp_48h, ..no_exp };
    assert!(!validate_ui21_fields(&watch_input, &too_far), "sub-minute codemode rejects expiresAt > 24h");
}

#[test]
fn ui21_notification_settings_popover_validates_and_saves_quiet_hours_and_daily_cap() {
    assert!(validate_quiet_time_hhmm("22:00"));
    assert!(validate_quiet_time_hhmm("07:30"));
    assert!(!validate_quiet_time_hhmm("24:00"));
    assert!(!validate_quiet_time_hhmm("7:00"));
    assert_eq!(parse_daily_limit_text("0"), Some(0));
    assert_eq!(parse_daily_limit_text("50"), Some(50));
    assert_eq!(parse_daily_limit_text("51"), None);

    let mut host = UiEnhancementsHost::default();
    host.state.settings = Some(ScheduledTaskSettings::default());
    let mut h = mount_host(host);

    assert!(h.click("sched-notification-settings-btn"));
    h.settle();
    assert!(has_text(&h, "Notification settings"));
    assert!(h.click("sched-quiet-hours-switch"));
    h.settle();
    assert!(h.by_key("sched-quiet-start").is_some());
    assert!(h.by_key("sched-quiet-end").is_some());
    assert!(h.click("sched-notif-save"));
    h.settle();

    assert_eq!(h.state().saved_notif.len(), 1);
    let (quiet, limit) = &h.state().saved_notif[0];
    assert_eq!(*limit, 20);
    assert_eq!(quiet.as_ref().map(|q| (q.enabled, q.start.as_str(), q.end.as_str())), Some((true, "22:00", "07:00")));
}

#[test]
fn ui21_completed_badge_one_shot_expiry_and_fix_with_aiden_in_task_detail() {
    let mut completed = ScheduledTask::default();
    completed.id = "t-done".to_owned();
    completed.name = "One-shot deploy check".to_owned();
    completed.enabled = false;
    completed.run_at = Some(NOW_MS - 60_000);
    completed.completed_at = Some(NOW_MS - 30_000);
    completed.timezone = "UTC".to_owned();

    let mut failed = ScheduledTask::default();
    failed.id = "t-fail".to_owned();
    failed.name = "Broken nightly".to_owned();
    failed.enabled = true;
    failed.expires_at = Some(NOW_MS + 3_600_000);
    failed.timezone = "UTC".to_owned();
    failed.last_result = Some(ScheduledRunResult::Error);
    failed.last_error = Some("Connector token expired".to_owned());
    failed.precheck = Some(ScheduledTaskCodemodePrecheck { code: "return { wake: true };".to_owned(), args: None });
    failed.prompt = Some("Check billing alerts".to_owned());

    assert!(format_one_shot_schedule(NOW_MS, "UTC").starts_with("Once on "));
    assert!(format_expiry_label(NOW_MS, "UTC").starts_with("Stops "));
    let fix_prompt = build_fix_scheduled_task_prompt(&failed);
    assert!(fix_prompt.contains("Broken nightly"));
    assert!(fix_prompt.contains("Connector token expired"));
    let bot_prompt = build_fix_bot_routine_prompt("Ops Bot", "Morning brief", "Summarize alerts", Some("timeout"));
    assert!(bot_prompt.contains("Ops Bot") && bot_prompt.contains("timeout"));

    let mut host = UiEnhancementsHost::default();
    host.state.settings = Some(ScheduledTaskSettings::default());
    host.state.tasks = vec![completed, failed];
    host.state.selected_task_id = Some("t-done".to_owned());
    let mut h = mount_host(host);
    assert!(has_text(&h, "Completed"));

    h.update(|s, _| s.state.selected_task_id = Some("t-fail".to_owned()));
    h.settle();
    assert!(has_text(&h, "JS pre-check"));
    assert!(has_text_containing(&h, "Stops "));
    assert!(h.click("sched-detail-fix-with-aiden"));
    h.settle();
    assert_eq!(h.state().fixed_prompts.len(), 1);
    assert!(h.state().fixed_prompts[0].contains("Connector token expired"));
}

#[test]
fn ui21_editor_codemode_watch_and_mcp_event_trigger_test_check_and_save() {
    let mut host = UiEnhancementsHost::default();
    host.state.settings = Some(ScheduledTaskSettings::default());
    host.state.mcp_servers = vec![
        EditorMcpServer { id: "srv-global".to_owned(), name: "Linear".to_owned(), enabled: true, hidden: false },
        EditorMcpServer { id: "srv-off".to_owned(), name: "Disabled".to_owned(), enabled: false, hidden: false },
    ];
    host.mcp_events = vec![McpPushEventDescriptor {
        server_id: "srv-global".to_owned(),
        event: "notifications/resources/updated".to_owned(),
        description: Some("Resource updated".to_owned()),
        resource_uri: Some("linear://issues".to_owned()),
    }];
    host.codemode_test_result = Some(Ok(ScheduledTaskCodemodeTestResult {
        ok: true,
        would_wake: true,
        wake_prompt: Some("2 urgent issues".to_owned()),
        wake_summary: Some("Urgent issues found".to_owned()),
        next_state: None,
        done: None,
        logs: Vec::new(),
        tool_calls: vec!["list_issues".to_owned()],
        approved_tools: vec!["list_issues".to_owned()],
        digest: None,
        duration_ms: 9,
        error: None,
    }));

    let mut initial = ScheduledTaskInput::default();
    initial.name = "Issue watcher".to_owned();
    initial.mode = Some(ScheduledTaskMode::Llm);
    initial.prompt = Some("Triage urgent issues".to_owned());
    initial.trigger = Some(Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode {
            code: "return { wake: true, prompt: 'go' };".to_owned(),
            args: None,
        },
        every_minutes: 5,
        every_seconds: None,
        agent_proposed: None,
    }));
    host.state.editor = Some(ScheduledEditorState::new(initial));
    let mut h = mount_host(host);

    assert!(h.click("sched-editor-codemode-test"));
    h.settle();
    assert_eq!(h.state().codemode_test_calls, 1);
    assert!(has_text(&h, "Would wake Aiden"));
    assert!(has_text(&h, "Urgent issues found"));

    // Switch trigger to MCP event and load advertised events.
    h.update(|s, _| {
        s.scheduled_editor_action(EditorAction::Choose(EditorSelect::When, "mcp_event".to_owned()));
        s.scheduled_editor_action(EditorAction::Choose(EditorSelect::McpEventServer, "srv-global".to_owned()));
    });
    h.settle();
    assert!(h.click("sched-editor-mcp-load-events"));
    h.settle();
    assert!(h.click("sched-editor-mcp-event-opt-0"));
    h.settle();
    let eff = h.state().state.editor.as_ref().expect("editor").effective();
    match eff.trigger.flatten() {
        Some(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, .. }) => {
            assert_eq!(server_id, "srv-global");
            assert_eq!(event, "notifications/resources/updated");
            assert_eq!(resource_uri.as_deref(), Some("linear://issues"));
        }
        other => panic!("expected McpEvent trigger, got {other:?}"),
    }
}

#[test]
fn ui22_bot_routines_section_filters_runs_toggles_and_opens_bot() {
    let mut host = UiEnhancementsHost::default();
    host.state.settings = Some(ScheduledTaskSettings::default());
    host.state.bot_routines = vec![
        ScheduledBotRoutineItem {
            bot_id: "bot-ops".to_owned(),
            bot_name: "Ops Bot".to_owned(),
            routine_id: "r-morning".to_owned(),
            name: "Morning briefing".to_owned(),
            label: "Every day at 9:00 AM".to_owned(),
            enabled: true,
            last_error: None,
            pending_fire_count: 0,
            overdue_since: None,
        },
        ScheduledBotRoutineItem {
            bot_id: "bot-ops".to_owned(),
            bot_name: "Ops Bot".to_owned(),
            routine_id: "r-paused".to_owned(),
            name: "Weekly digest".to_owned(),
            label: "Every Monday at 8:00 AM".to_owned(),
            enabled: false,
            last_error: None,
            pending_fire_count: 0,
            overdue_since: None,
        },
    ];
    let mut h = mount_host(host);
    // EmptyState is hidden because Bot routines are present.
    assert!(!has_text(&h, "No scheduled tasks"));
    assert!(has_text(&h, "Bot routines"));
    assert!(has_text(&h, "Morning briefing"));
    assert!(has_text(&h, "Weekly digest"));

    assert!(h.click("sched-bot-routine-run-r-morning"));
    h.settle();
    assert_eq!(h.state().ran_routines, vec![("bot-ops".to_owned(), "r-morning".to_owned())]);

    assert!(h.click("sched-bot-routine-toggle-r-morning"));
    h.settle();
    assert_eq!(h.state().toggled_routines, vec![("bot-ops".to_owned(), "r-morning".to_owned(), false)]);

    assert!(h.click("sched-bot-routine-open-r-paused"));
    h.settle();
    assert_eq!(h.state().opened_bots, vec!["bot-ops".to_owned()]);

    // Active tab now hides both paused routines.
    h.update(|s, _| s.state.filter_tab = ScheduledFilterTab::Active);
    h.settle();
    assert!(!has_text(&h, "Bot routines"));
}

struct KeepAwakeSettingsHost {
    state: ScheduledSettingsPageState,
    toggled_bot_routines: Vec<bool>,
}

impl ScheduledSettingsHost for KeepAwakeSettingsHost {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState {
        &self.state
    }
    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState {
        &mut self.state
    }
    fn scheduled_settings_set_enabled(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_mode(&mut self, _mode: ScheduledTaskMode) {}
    fn scheduled_settings_set_permission(&mut self, _permission: ScheduledTaskPermission) {}
    fn scheduled_settings_set_default_mcp(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_default_notify(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_timezone(&mut self, _tz: String) {}
    fn scheduled_settings_set_check_backs(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_keep_awake(&mut self, enabled: bool) {
        self.state.settings.keep_awake_while_working = enabled;
    }
    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, enabled: bool) {
        self.toggled_bot_routines.push(enabled);
        self.state.settings.keep_awake_for_bot_routines = enabled;
    }
    fn scheduled_settings_open_tasks_view(&mut self) {}
    fn scheduled_settings_retry(&mut self) {}
}

#[test]
fn ui22_settings_keep_awake_for_bot_routines_toggles_and_hides_when_master_off() {
    let mut state = ScheduledSettingsPageState::default();
    state.keep_awake = KeepAwakeStatusView { supported: true, enabled: true, ..KeepAwakeStatusView::default() };
    state.settings.keep_awake_while_working = true;
    state.settings.keep_awake_for_bot_routines = false;

    let mut h = Harness::mount(
        KeepAwakeSettingsHost { state, toggled_bot_routines: Vec::new() },
        |s: &KeepAwakeSettingsHost, _: &mut Cx<KeepAwakeSettingsHost>| {
            let look = ScheduledLook::new(Pal::fallback(aiden_theme::Scheme::Light), Type::at(14.0, 13.0));
            aiden_feature_scheduled::settings_page::page(s, &look)
        },
        (900.0, 1600.0),
        false,
    );
    h.settle();
    let label = "Keep awake for upcoming Bot routines";
    assert!(!is_disabled(&h, "switch", label));
    assert!(!is_checked(&h, "switch", label));
    click_named(&mut h, "switch", label);
    assert!(is_checked(&h, "switch", label));
    assert_eq!(h.state().toggled_bot_routines, vec![true]);

    // Turning off master keep-awake hides the Bot routines sub-switch.
    h.update(|s, _| s.state.settings.keep_awake_while_working = false);
    h.settle();
    assert!(h.by_key("sched-keep-awake-bot-routines").is_none());
}
