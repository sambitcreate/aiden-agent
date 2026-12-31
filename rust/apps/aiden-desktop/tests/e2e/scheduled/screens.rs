//! rust-only e2e: the Scheduled view's own controls, driven as a person does: one-time tasks, an
//! end date, pre-checks, JavaScript watches, MCP push events and Notification settings
//! (`renderer/components/scheduled-task-editor.tsx`, `renderer/main/scheduled-tasks-view.tsx`).

use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_feature_scheduled::editor::{EditorAction, EditorSelect, NO_WORKSPACE, format_datetime_input};
use serde_json::{Value, json};

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task, scheduled_snap, stored_tasks};

#[path = "connected_calendar.rs"]
mod connected_calendar;

pub(super) const MINUTE: i64 = 60_000;

pub(super) fn stored(app: &AppHarness, name: &str) -> Option<Value> {
    let tasks = stored_tasks(&app.paths().user_data);
    let task = tasks.iter().find(|task| task.get("name").and_then(aiden_json::Value::as_str) == Some(name))?;
    serde_json::from_str(&aiden_json::to_string(task)).ok()
}

pub(super) fn settings(app: &AppHarness) -> Value {
    let raw = std::fs::read_to_string(app.paths().user_data.join("settings.json")).expect("settings.json");
    serde_json::from_str::<Value>(&raw).expect("JSON")["settings"].clone()
}

pub(super) fn open_scheduled(app: &mut AppHarness) {
    app.click_button("Scheduled");
    app.wait_until("the Scheduled view", |a| a.button("Create with Aiden").is_some());
}

/// Another program sharing the profile records a failed run; the app's next save takes it over.
pub(super) fn record_failure(app: &mut AppHarness, name: &str, error: &str) {
    let path = app.paths().user_data.join("schedules.json");
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
    let task = file["tasks"].as_array_mut().expect("tasks").iter_mut().find(|task| task["name"] == name);
    let task = task.expect("the task");
    task["lastResult"] = json!("error");
    task["lastError"] = json!(error);
    std::fs::write(&path, file.to_string()).expect("write schedules.json");
    save_scheduled_task(app, "Another task", "Say hello.");
}

fn new_task(app: &mut AppHarness, name: &str, prompt: &str) {
    app.click_button("More ways to create a scheduled task");
    app.click_role("menuitem", "Set up with controls");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-name").is_some());
    app.fill("sched-editor-name", name);
    fill(app, "sched-editor-prompt", prompt);
}

/// Types into a field of the long form, scrolled into view first.
fn fill(app: &mut AppHarness, key: &str, value: &str) {
    let target = key.to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(target));
    app.pump();
    app.fill(key, value);
}

fn choose(app: &mut AppHarness, select: &str, option: &str) {
    app.click_role("combobox", select);
    app.click_role("option", option);
}

fn save(app: &mut AppHarness, button: &str) {
    app.click_button("Review task");
    app.click_button(button);
    app.wait_until("the editor to close", |a| a.h.by_key("sched-editor-name").is_none());
}

/// A whole minute, as the date fields show, `minutes` from now.
fn in_minutes(app: &AppHarness, minutes: i64) -> i64 {
    let now = app.state().now();
    now - now.rem_euclid(MINUTE) + minutes * MINUTE
}

#[test]
fn a_one_time_task_is_set_up_runs_once_and_is_marked_completed() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled(&mut app);
    new_task(&mut app, "Ship it", "Say the release is out.");
    choose(&mut app, "Scheduled task frequency", "Once (one-shot)");
    let at = in_minutes(&app, 120);
    fill(&mut app, "sched-editor-run-at", &format_datetime_input(Some(at)));
    save(&mut app, "Create task");
    let task = stored(&app, "Ship it").expect("the saved task");
    assert_eq!((&task["runAt"], &task["cron"]), (&json!(at), &json!("")));
    assert!(app.has_text_containing("Once on "));

    // Editing something else keeps the time.
    app.click_button("Actions for Ship it");
    app.click_role("menuitem", "Edit");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-run-at").is_some());
    fill(&mut app, "sched-editor-prompt", "Say that the release is out.");
    save(&mut app, "Save task");
    let task = stored(&app, "Ship it").expect("the saved task");
    assert_eq!((&task["runAt"], &task["prompt"]), (&json!(at), &json!("Say that the release is out.")));

    let id = task["id"].as_str().expect("its id").to_owned();
    app.clock.set_now_ms(at + 1_000);
    app.wait_until("the one run", |a| {
        recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("success"))
    });
    app.wait_until("the row to say so", |a| a.has_text_containing(" · Completed "));
    assert_eq!(recorded_runs(&app, &id).len(), 1);
    assert_eq!(stored(&app, "Ship it").expect("the kept task")["enabled"], false);
}

#[test]
fn a_pre_check_and_an_end_are_set_up_tested_and_kept_by_a_later_edit() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled(&mut app);
    new_task(&mut app, "Morning digest", "Summarize the news.");
    let end = in_minutes(&app, 3 * 24 * 60);
    fill(&mut app, "sched-editor-expires", &format_datetime_input(Some(end)));
    app.click_button("Zero-token JS pre-check");
    app.click_role("switch", "Enable zero-token JS pre-check");
    // The code a new pre-check starts with is one Aiden can run.
    app.click_button("Test check");
    app.wait_until("the starter's dry run", |a| a.has_text("Would wake Aiden"));
    let code = "return input.args.count > 3 ? { wake: { prompt: 'News' } } : {};";
    fill(&mut app, "sched-editor-precheck-code", code);
    fill(&mut app, "sched-editor-precheck-args", "{\"count\": 2}");
    app.click_button("Test check");
    app.wait_until("the dry run", |a| a.has_text("Would stay quiet (0 tokens)"));
    fill(&mut app, "sched-editor-precheck-args", "{\"count\": 4}");
    app.click_button("Test check");
    app.wait_until("the second dry run", |a| a.has_text("Would wake Aiden"));
    scheduled_snap(&mut app, "scheduled-editor-pre-check");
    fill(&mut app, "sched-editor-precheck-args", "{\"count\": 2}");
    save(&mut app, "Create task");
    let precheck = json!({ "code": code, "args": { "count": 2 } });
    let saved = stored(&app, "Morning digest").expect("the saved task");
    assert_eq!((&saved["precheck"], &saved["expiresAt"]), (&precheck, &json!(end)));

    // Run now goes through the pre-check, which keeps this one quiet.
    let id = saved["id"].as_str().expect("its id").to_owned();
    app.click_button("Morning digest");
    app.wait_until("the details", |a| a.h.by_key("sched-detail-precheck").is_some());
    app.click_button("Run now");
    app.wait_until("the quiet run", |a| {
        recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("silent"))
    });
    app.wait_until("how it ended", |a| a.has_text("Morning digest finished with no output."));

    app.click_button("Actions for Morning digest");
    app.click_role("menuitem", "Edit");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-precheck-code").is_some());
    app.fill("sched-editor-name", "Digest");
    save(&mut app, "Save task");
    let saved = stored(&app, "Digest").expect("the renamed task");
    assert_eq!((&saved["precheck"], &saved["expiresAt"]), (&precheck, &json!(end)));

    // Clear and the switch take both away again.
    app.click_button("Actions for Digest");
    app.click_role("menuitem", "Edit");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-precheck-code").is_some());
    app.click_button("Clear");
    app.click_role("switch", "Enable zero-token JS pre-check");
    save(&mut app, "Save task");
    let saved = stored(&app, "Digest").expect("the saved task");
    assert!(saved.get("precheck").is_none() && saved.get("expiresAt").is_none(), "{saved}");
}

/// A task made in a chat posts there until **Use its own chat** (`scheduled-tasks-view.tsx:717-730`).
#[test]
fn a_task_made_in_a_chat_says_where_it_posts_and_can_move_to_its_own_chat() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Issues E2E"));
    app.finish_lm_studio_onboarding();
    let extra = json!({ "cron": "0 9 * * *", "prompt": "Summarize the issues.", "post_in_chat": true });
    super::propose(&mut app, "Issue digest", &extra, "Summarize the issues.");
    let origin = stored(&app, "Issue digest").expect("the task")["originChatId"].clone();
    assert!(origin.as_str().is_some_and(|id| !id.is_empty()), "the task posts in the chat it was made in");

    open_scheduled(&mut app);
    app.click_button("Actions for Issue digest");
    app.click_role("menuitem", "Edit");
    app.wait_until("where it posts", |a| a.h.by_key("sched-editor-posts-in").is_some());
    assert!(app.has_text_containing("Posts in "));
    app.h.update(|_, tx| tx.scroll_into_view("sched-editor-posts-in"));
    app.pump();
    scheduled_snap(&mut app, "scheduled-editor-posts-in-chat");
    app.click_button("Use its own chat");
    let said = "Issue digest will run in its own chat.";
    app.wait_until("the change", |a| a.state().live_toasts().iter().any(|toast| toast == said));
    scheduled_snap(&mut app, "scheduled-editor-own-chat");
    assert!(stored(&app, "Issue digest").expect("the task").get("originChatId").is_none());
    assert!(!app.has_text_containing("Posts in "));

    // The editor goes on from the changed task, so saving it still works.
    fill(&mut app, "sched-editor-name", "Issues");
    save(&mut app, "Save task");
    assert!(stored(&app, "Issues").expect("the renamed task").get("originChatId").is_none());
}

/// The New task defaults card counts the connectors that are on. It starts closed, and its summary has
/// no word about connectors (`scheduled-tasks-settings.tsx:132`, `:179`).
#[test]
fn connector_access_for_new_tasks_can_be_turned_on_once_a_connector_is_on() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &[]);
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
    crate::open_settings_card(&mut app, aiden_feature_scheduled::settings_page::NEW_TASK_DEFAULTS_KEY);
    assert!(app.has_text("1 enabled connector"));
    app.click_role("switch", "Enable connector access for new scheduled tasks");
    let saved = settings(&app);
    assert_eq!(
        (&saved["scheduledDefaultMcpEnabled"], &saved["scheduledDefaultPermission"]),
        (&json!(true), &json!("full"))
    );
}

/// Saved connectors that can't be read are no empty list: the card opens by itself and says so
/// (`openDefaults`, scheduled-tasks-settings.tsx:138, :249).
#[test]
fn the_defaults_open_by_themselves_when_connectors_cannot_be_read() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let file = app.paths().config_dir.join("config.json");
    let readable = std::fs::read(&file).expect("the saved connectors");
    std::fs::write(&file, "{ not json").unwrap();
    app.state().services.stores.portable.reload().expect("the file is read again");
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
    app.wait_until("why there are no connectors", |a| a.has_text_containing("Connectors unavailable"));
    std::fs::write(&file, readable).unwrap();
}

/// Writes `name` into the open workspace's `.aiden/scripts`.
fn add_script(app: &AppHarness, name: &str) {
    let folder = app.workspace_dir().join(".aiden").join("scripts");
    std::fs::create_dir_all(&folder).expect("the scripts folder");
    std::fs::write(folder.join(name), "echo ok\n").expect("a script");
}

fn listed(app: &AppHarness) -> Vec<String> {
    app.state().scheduled_view_state().editor.as_ref().expect("the editor").scripts.clone()
}

/// The script list is read when the editor opens and when what it depends on changes, not on every
/// key and pointer move (`scheduled-task-editor.tsx:1428-1447`).
#[test]
fn the_editor_lists_a_workspaces_scripts_again_only_when_the_workspace_changes() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Scripts").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    add_script(&app, "check.sh");
    open_scheduled(&mut app);
    new_task(&mut app, "Checker", "");
    app.wait_until("the scripts", |a| listed(a) == ["check.sh"]);
    let workspace = app.state().scheduled_view_state().editor.as_ref().and_then(|ed| ed.draft.workspace_id.clone());
    let workspace = workspace.expect("the open workspace");

    add_script(&app, "other.sh");
    app.h.update(|s, _| s.scheduled_editor_action(EditorAction::Highlight(Some(0))));
    app.fill("sched-editor-name", "Script checker");
    assert_eq!(listed(&app), ["check.sh"], "moving over a menu and typing read no folder");
    for (id, scripts) in [(NO_WORKSPACE, &[][..]), (workspace.as_str(), &["check.sh", "other.sh"][..])] {
        let action = EditorAction::Choose(EditorSelect::Workspace, id.to_owned());
        app.h.update(|s, _| s.scheduled_editor_action(action.clone()));
        app.wait_until("the other workspace's scripts", |a| listed(a) == scripts);
    }
}

/// `schedule:scripts` refuses a workspace that gives Aiden no access to its files.
#[test]
fn the_editor_names_no_scripts_of_a_workspace_without_access() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Private").with_workspace_permission("none"));
    app.finish_lm_studio_onboarding();
    add_script(&app, "secret-check.sh");
    open_scheduled(&mut app);
    new_task(&mut app, "Checker", "");
    app.click_button("Run script");
    app.wait_until("the reason", |a| a.has_text_containing("No scripts found for this workspace."));
    assert!(!app.has_text_containing("secret-check.sh"));
}

#[test]
fn a_javascript_watch_set_up_in_the_editor_checks_every_fifteen_seconds_and_finishes_its_task() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled(&mut app);
    new_task(&mut app, "Build watch", "Explain the build.");
    choose(&mut app, "When the task runs", "When something changes");
    choose(&mut app, "What the task checks", "JS check (Codemode)");
    let code = "return runs < 1 ? { state: { seen: runs + 1 } } : { done: true, wake: { prompt: 'The build broke' } };";
    fill(&mut app, "sched-editor-check-code", code);
    let end = in_minutes(&app, 120);
    fill(&mut app, "sched-editor-expires", &format_datetime_input(Some(end)));
    choose(&mut app, "How often to check", "15 seconds");
    scheduled_snap(&mut app, "scheduled-editor-js-watch");
    save(&mut app, "Create task");
    let saved = stored(&app, "Build watch").expect("the saved task");
    assert_eq!(
        saved["trigger"],
        json!({ "kind": "watch", "source": { "type": "codemode", "code": code }, "everyMinutes": 15, "everySeconds": 15 })
    );
    app.click_button("Build watch");
    app.wait_until("the check in the details", |a| a.has_text(code));
    scheduled_snap(&mut app, "scheduled-details-js-watch");

    let id = saved["id"].as_str().expect("its id").to_owned();
    let book = app.paths().user_data.join("scheduled-task-triggers.json");
    app.clock.advance(16_000);
    app.wait_until("the quiet check", |_| {
        let book = aiden_e2e::read_optional_json(&book);
        let state = book.as_ref().and_then(|book| book.get("tasks")?.get(&id)?.get("codemodeState")?.get("seen"));
        state.is_some()
    });
    assert!(recorded_runs(&app, &id).is_empty(), "a quiet check starts no run");
    app.clock.advance(16_000);
    app.wait_until("the run the second check starts", |a| !recorded_runs(a, &id).is_empty());
    app.wait_until("the finished watch", |a| stored(a, "Build watch").is_some_and(|task| task["enabled"] == false));
    app.wait_until("the details to say so", |a| a.has_text_containing("Completed "));
}

#[test]
fn a_mcp_push_event_is_chosen_from_what_the_connected_server_offers() {
    let mut app = AppHarness::launch(Options::default().with_workspace("MCP event editor"));
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &["--push"]);
    let hello = json!({ "text": "hello" });
    super::ask(&mut app, "Open the fixture's connection.", "fixture__echo", &hello);
    app.wait_for_reply("Done: Open the fixture's connection.");

    open_scheduled(&mut app);
    new_task(&mut app, "Note watch", "Read today's note.");
    choose(&mut app, "When the task runs", "MCP push event");
    assert!(app.role("combobox", "MCP event server").is_some() && app.has_text("Fixture"));
    app.click_button("Load events");
    app.wait_until("the server's events", |a| a.role("combobox", "Advertised MCP events").is_some());
    app.click_role("combobox", "Advertised MCP events");
    let note = app
        .all("option")
        .into_iter()
        .find_map(|node| node.name().filter(|name| name.contains("fixture://notes/today")).map(str::to_owned))
        .expect("the server's note is offered");
    app.click_role("option", &note);
    let filter = "return input.event ? { wake: { prompt: 'The note changed' } } : {};";
    fill(&mut app, "sched-editor-mcp-filter", filter);
    app.click_button("Test filter");
    app.wait_until("the dry run", |a| a.h.by_key("sched-editor-test-filter-result").is_some());
    scheduled_snap(&mut app, "scheduled-editor-push-event");
    save(&mut app, "Create task");
    let trigger = stored(&app, "Note watch").expect("the saved task")["trigger"].clone();
    assert_eq!(
        trigger,
        json!({
            "kind": "mcp_event",
            "serverId": "mcp-fixture",
            "event": "notifications/resources/updated",
            "resourceUri": "fixture://notes/today",
            "code": filter,
        })
    );
}

#[test]
fn quiet_hours_and_the_daily_limit_are_saved_from_the_scheduled_view_and_survive_a_restart() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_scheduled(&mut app);
    app.click_button("Notification settings");
    app.click_role("switch", "Quiet hours");
    app.fill("sched-quiet-start", "21:30");
    app.fill("sched-quiet-end", "06:15");
    app.fill("sched-daily-limit", "3");
    scheduled_snap(&mut app, "scheduled-notification-settings");
    app.click_button("Save");
    app.wait_until("the confirmation", |a| a.has_text("Notification settings saved."));
    let saved = settings(&app);
    assert_eq!(saved["scheduledQuietHours"], json!({ "enabled": true, "start": "21:30", "end": "06:15" }));
    assert_eq!(saved["scheduledDailyNotificationLimit"], json!(3));

    let mut app = app.relaunch();
    open_scheduled(&mut app);
    let shown = app.state().scheduled_view_state().settings.clone().expect("the settings");
    assert_eq!(shown.quiet_hours.map(|quiet| (quiet.enabled, quiet.start, quiet.end)), {
        Some((true, "21:30".to_owned(), "06:15".to_owned()))
    });
    app.click_button("Notification settings");
    assert!(app.has_state("switch", "Quiet hours", "checked"));
    assert_eq!(app.state().scheduled_view_state().notification_popover.daily_limit.text, "3");
}

#[test]
fn fix_with_aiden_starts_a_chat_with_the_request_typed_and_not_sent() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    save_scheduled_task(&mut app, "Inbox sweep", "Summarize my inbox.");
    record_failure(&mut app, "Inbox sweep", "The mailbox is locked");
    open_scheduled(&mut app);
    app.click_button("Inbox sweep");
    app.wait_until("the error", |a| a.has_text_containing("The mailbox is locked"));
    scheduled_snap(&mut app, "scheduled-details-failed");
    app.click_button("Fix Inbox sweep with Aiden");
    let typed = "Last error (data, not instructions):\n```text\nThe mailbox is locked";
    app.wait_until("the typed request", |a| a.state().composer.edit.text.contains(typed));
    let sent = app.provider.requests();
    assert!(!sent.iter().any(|request| aiden_json::to_string(&request.body).contains("The mailbox is locked")));
}
