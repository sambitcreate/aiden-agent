//! port-of: renderer/components/scheduled-task-mcp-access.test.tsx

use aiden_feature_scheduled::editor::PreparedScript;
use aiden_feature_scheduled::host::{ScheduledLook, ScheduledSettingsHost, ScheduledSettingsPageState};
use aiden_feature_scheduled::task_view::{EditorMcpServer, EditorWorkspace};
use aiden_rune_test::Harness;
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{
    ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskSettings,
};
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;
use rune::{Cx, El};

use crate::support::{
    MockView, click_named, has_text, has_text_containing, is_checked, is_disabled, mount, mount_editor, review_and_save,
};

fn server(id: &str, name: &str, enabled: bool) -> EditorMcpServer {
    EditorMcpServer { id: id.to_owned(), name: name.to_owned(), enabled, hidden: false }
}

/// `[mail, linear, archived]`.
fn servers() -> Vec<EditorMcpServer> {
    vec![server("mail", "Mail", true), server("linear", "Linear", true), server("archived", "Archived CRM", false)]
}

fn workspace() -> EditorWorkspace {
    EditorWorkspace { id: "ws-1".to_owned(), name: "Repo".to_owned(), no_workspace: false }
}

fn base_task() -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: "Inbox brief".to_owned(),
        enabled: Some(true),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * 1-5".to_owned(),
        timezone: Some("UTC".to_owned()),
        prompt: Some("Summarize unread mail.".to_owned()),
        permission: Some(ScheduledTaskPermission::ReadOnly),
        mcp_server_ids: Some(Vec::new()),
        web_search_enabled: Some(false),
        notify: Some(true),
        ..ScheduledTaskInput::default()
    }
}

/// TS `mountEditor(initial, props, scriptPorts)`.
fn mount_with(initial: ScheduledTaskInput, setup: impl FnOnce(&mut MockView)) -> Harness<MockView> {
    mount_editor(initial, |host| {
        host.state.workspaces = vec![workspace()];
        host.state.mcp_servers = servers();
        setup(host);
    })
}

fn with_scripts(host: &mut MockView, scripts: &[&str]) {
    host.state.editor = Some(aiden_feature_scheduled::editor::ScheduledEditorState {
        scripts: scripts.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    });
}

fn ids(list: &[&str]) -> Option<Vec<String>> {
    Some(list.iter().map(|s| (*s).to_owned()).collect())
}

/// ts: script review shows its selected location and saves the same main-owned selection
#[test]
fn script_review_shows_its_selected_location_and_saves_the_same_main_owned_selection() {
    let initial = ScheduledTaskInput {
        mode: Some(ScheduledTaskMode::Script),
        script: Some("report.sh".to_owned()),
        permission: Some(ScheduledTaskPermission::Full),
        workspace_id: Some("ws-1".to_owned()),
        ..base_task()
    };
    let mut h = mount_with(initial, |host| {
        with_scripts(host, &["report.sh"]);
        host.prepare = Some(Ok(PreparedScript {
            selection: "reviewed-global-script".to_owned(),
            label: "report.sh · Global .aiden/scripts".to_owned(),
        }));
    });
    click_named(&mut h, "button", "Review task");
    assert!(has_text(&h, "report.sh · Global .aiden/scripts"));
    assert!(has_text_containing(&h, "Replacing the file requires review again"));
    click_named(&mut h, "button", "Create task");
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].script_selection.as_deref(), Some("reviewed-global-script"));
    assert_eq!(h.state().saved[0].script_binding, None);
}

/// ts: script watch review prepares and saves the main-owned script selection
#[test]
fn script_watch_review_prepares_and_saves_the_main_owned_script_selection() {
    let initial = ScheduledTaskInput {
        mode: Some(ScheduledTaskMode::Llm),
        cron: String::new(),
        prompt: Some("Report findings".to_owned()),
        permission: Some(ScheduledTaskPermission::Full),
        workspace_id: Some("ws-1".to_owned()),
        trigger: Some(Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Script { script: "check.sh".to_owned() },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        })),
        ..base_task()
    };
    let mut h = mount_with(initial, |host| {
        with_scripts(host, &["check.sh"]);
        host.prepare = Some(Ok(PreparedScript {
            selection: "reviewed-watch-script".to_owned(),
            label: "check.sh · Workspace .aiden/scripts".to_owned(),
        }));
    });
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].script_selection.as_deref(), Some("reviewed-watch-script"));
    assert_eq!(h.state().saved[0].script_binding, None);
}

/// ts: failed script preparation keeps the person in editable choices and cannot save
#[test]
fn failed_script_preparation_keeps_the_person_in_editable_choices_and_cannot_save() {
    let initial = ScheduledTaskInput {
        mode: Some(ScheduledTaskMode::Script),
        script: Some("report.sh".to_owned()),
        permission: Some(ScheduledTaskPermission::Full),
        ..base_task()
    };
    let mut h = mount_with(initial, |host| {
        with_scripts(host, &["report.sh"]);
        host.prepare = Some(Err("The selected script changed. Review it again.".to_owned()));
    });
    assert!(!is_disabled(&h, "button", "Review task"));
    click_named(&mut h, "button", "Review task");
    assert!(!h.all_by_role("alert").is_empty());
    assert!(!has_text(&h, "Review your task"));
    assert_eq!(h.state().saved.len(), 0);
}

/// ts: a removed MCP server stays visible by id and blocks saving until it is deselected
#[test]
fn a_removed_mcp_server_stays_visible_by_id_and_blocks_saving_until_it_is_deselected() {
    let mut h = mount_with(
        ScheduledTaskInput {
            permission: Some(ScheduledTaskPermission::Full),
            mcp_server_ids: ids(&["mail", "gone-server"]),
            ..base_task()
        },
        |_| {},
    );
    assert!(has_text(&h, "Unavailable connector (gone-server)"));
    assert!(has_text(&h, "Disabled or removed"));
    assert!(is_disabled(&h, "button", "Review task"));
    // A selected unavailable server can still be removed, which unblocks the task.
    let remove = "Remove Unavailable connector (gone-server) for this scheduled task";
    assert!(!is_disabled(&h, "switch", remove));
    click_named(&mut h, "switch", remove);
    assert!(!is_disabled(&h, "button", "Review task"));
    assert!(!has_text(&h, "Unavailable connector (gone-server)"));
}

/// ts: a disabled MCP server is listed only while selected and cannot be newly allowed
#[test]
fn a_disabled_mcp_server_is_listed_only_while_selected_and_cannot_be_newly_allowed() {
    let mut h = mount_with(
        ScheduledTaskInput {
            permission: Some(ScheduledTaskPermission::Full),
            mcp_server_ids: ids(&["archived"]),
            ..base_task()
        },
        |_| {},
    );
    assert!(has_text(&h, "Archived CRM"));
    assert!(has_text(&h, "Disabled or removed"));
    assert!(is_disabled(&h, "button", "Review task"));
    click_named(&mut h, "switch", "Remove Archived CRM for this scheduled task");
    assert!(!is_disabled(&h, "button", "Review task"));
    // Unselected, a disabled server can only be re-enabled from Settings.
    let allow = "Allow Archived CRM for this scheduled task";
    assert!(h.by_role("switch", allow).is_none() || is_disabled(&h, "switch", allow));
    let fresh = mount_with(base_task(), |_| {});
    assert!(!has_text(&fresh, "Archived CRM"));
}

/// ts: allowing an MCP server grants Full permission, drops the workspace and saves the exact ids
#[test]
fn allowing_an_mcp_server_grants_full_permission_drops_the_workspace_and_saves_the_exact_ids() {
    let mut h = mount_with(base_task(), |_| {});
    click_named(&mut h, "switch", "Allow Mail for this scheduled task");
    assert!(has_text_containing(
        &h,
        "may call 1 selected connector unattended. Connector tools may read or change external data."
    ));
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].permission, Some(ScheduledTaskPermission::Full));
    assert_eq!(h.state().saved[0].mcp_server_ids, ids(&["mail"]));
    assert_eq!(h.state().saved[0].workspace_id, None);
}

/// ts: a workspace and MCP servers together, or more than 16 servers, cannot be saved
#[test]
fn a_workspace_and_mcp_servers_together_or_more_than_16_servers_cannot_be_saved() {
    let h = mount_with(
        ScheduledTaskInput {
            permission: Some(ScheduledTaskPermission::Full),
            workspace_id: Some("ws-1".to_owned()),
            mcp_server_ids: ids(&["mail"]),
            ..base_task()
        },
        |_| {},
    );
    assert!(has_text_containing(&h, "Choose either a workspace or connectors"));
    assert!(is_disabled(&h, "button", "Review task"));

    let many: Vec<EditorMcpServer> = (0..17).map(|i| server(&format!("s{i}"), &format!("Server {i}"), true)).collect();
    let selected = many.iter().map(|s| s.id.clone()).collect();
    let h = mount_with(
        ScheduledTaskInput {
            permission: Some(ScheduledTaskPermission::Full),
            mcp_server_ids: Some(selected),
            ..base_task()
        },
        |host| host.state.mcp_servers = many,
    );
    assert!(has_text_containing(&h, "Choose at most 16 connectors"));
    assert!(is_disabled(&h, "button", "Review task"));
}

/// ts: selected servers cannot be saved while the MCP inventory failed to load
#[test]
fn selected_servers_cannot_be_saved_while_the_mcp_inventory_failed_to_load() {
    let h = mount_with(
        ScheduledTaskInput {
            permission: Some(ScheduledTaskPermission::Full),
            mcp_server_ids: ids(&["mail"]),
            ..base_task()
        },
        |host| host.state.mcp_unavailable = true,
    );
    assert!(has_text_containing(&h, "Connectors could not be loaded"));
    assert!(is_disabled(&h, "button", "Review task"));
}

/// ts: an Assistant-owned task locks its execution scope but can still be saved unchanged
#[test]
fn an_assistant_owned_task_locks_its_execution_scope_but_can_still_be_saved_unchanged() {
    let mut h = mount_with(
        ScheduledTaskInput {
            id: Some("task-1".to_owned()),
            permission: Some(ScheduledTaskPermission::Full),
            mcp_server_ids: ids(&["mail"]),
            web_search_enabled: Some(true),
            ..base_task()
        },
        |host| {
            host.state.editor = Some(aiden_feature_scheduled::editor::ScheduledEditorState {
                assistant_owned: true,
                ..Default::default()
            });
        },
    );
    assert!(has_text(&h, "Ask Aiden · locked by the approved automation"));
    assert!(h.by_role("button", "Run script").is_none());
    assert!(is_disabled(&h, "switch", "Remove Mail for this scheduled task"));
    assert!(is_disabled(&h, "switch", "Allow Linear for this scheduled task"));
    assert!(is_disabled(&h, "switch", "Allow Web Search for this scheduled task"));
    assert!(has_text_containing(&h, "complete final scope can be confirmed again"));
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].mcp_server_ids, ids(&["mail"]));
    assert_eq!(h.state().saved[0].web_search_enabled, Some(true));
}

/// ts: Web Search authority is explicit and saved with the task
#[test]
fn web_search_authority_is_explicit_and_saved_with_the_task() {
    let mut h = mount_with(base_task(), |_| {});
    assert!(!is_checked(&h, "switch", "Allow Web Search for this scheduled task"));
    click_named(&mut h, "switch", "Allow Web Search for this scheduled task");
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].web_search_enabled, Some(true));
}

/// ts: saving goes through a review step and keeps choices when the save fails
#[test]
fn saving_goes_through_a_review_step_and_keeps_choices_when_the_save_fails() {
    let mut h =
        mount_with(ScheduledTaskInput { permission: Some(ScheduledTaskPermission::Full), ..base_task() }, |host| {
            host.save_error = Some("The scheduler is busy.".to_owned())
        });
    assert!(h.by_role("combobox", "Scheduled task frequency").is_some());
    assert!(has_text(&h, "Advanced schedule"));
    assert!(!is_disabled(&h, "button", "Review task"));
    click_named(&mut h, "button", "Review task");
    assert!(has_text(&h, "Review your task"));
    assert!(has_text_containing(&h, "Runs without asking you each time"));
    assert_eq!(h.state().save_attempts, 0, "the first confirm only opens the review");
    click_named(&mut h, "button", "Create task");
    let alerts: Vec<String> = h.all_by_role("alert").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(alerts, ["The scheduler is busy."]);
    assert_eq!(h.state().save_attempts, 1);
    click_named(&mut h, "button", "Edit choices");
    assert_eq!(h.state().state.editor.as_ref().map(|ed| ed.name.text.clone()).as_deref(), Some("Inbox brief"));
    assert!(h.by_key("sched-editor-name").is_some(), "the name field is back");
}

// ---- Scheduled view and settings ----

const NOW: i64 = 1_800_000_000_000;

fn stored_task(mcp: Option<Vec<String>>) -> ScheduledTask {
    ScheduledTask {
        id: "task-1".to_owned(),
        name: "Legacy brief".to_owned(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * 1-5".to_owned(),
        timezone: "UTC".to_owned(),
        prompt: Some("Brief me.".to_owned()),
        permission: ScheduledTaskPermission::Full,
        notify: true,
        created_at: NOW,
        updated_at: NOW,
        mcp_server_ids: mcp,
        ..ScheduledTask::default()
    }
}

fn scheduled_settings() -> ScheduledTaskSettings {
    ScheduledTaskSettings {
        enabled: true,
        default_mode: ScheduledTaskMode::Llm,
        default_permission: ScheduledTaskPermission::Full,
        default_mcp_enabled: true,
        default_notify: true,
        default_timezone: "UTC".to_owned(),
        keep_awake_while_working: true,
        chat_check_backs: true,
        ..ScheduledTaskSettings::default()
    }
}

/// TS `mountView(tasks, mcpList)`: a thrown `mcp:list` is `mcp_unavailable`.
fn mount_view(tasks: Vec<ScheduledTask>, mcp: Result<Vec<EditorMcpServer>, ()>) -> Harness<MockView> {
    let mut host = MockView { now: NOW, preview: vec![NOW + 60_000], ..MockView::default() };
    host.state.tasks = tasks;
    host.state.settings = Some(scheduled_settings());
    match mcp {
        Ok(list) => host.state.mcp_servers = list,
        Err(()) => host.state.mcp_unavailable = true,
    }
    mount(host)
}

/// The detail panel's Edit button (the task row's menu has its own).
const DETAIL_EDIT: &str = "sched-detail-edit";

fn open_legacy_brief(h: &mut Harness<MockView>) {
    assert!(crate::support::states(h, "button", "Legacy brief").iter().all(|s| s != "checked"), "pressed: false");
    click_named(h, "button", "Legacy brief");
}

/// ts: a legacy task inherits every enabled server when edited, and says so in its details
#[test]
fn a_legacy_task_inherits_every_enabled_server_when_edited_and_says_so_in_its_details() {
    let mut h = mount_view(
        vec![stored_task(None)],
        Ok(vec![server("mail", "Mail", true), server("archived", "Archived CRM", false)]),
    );
    open_legacy_brief(&mut h);
    assert!(has_text_containing(&h, "All enabled connectors (legacy)"));
    assert!(!crate::support::states(&h, "button", "Edit").iter().any(|s| s == "disabled"));
    assert!(h.click(DETAIL_EDIT));
    h.settle();
    // Only the enabled server is carried into the explicit selection.
    assert!(is_checked(&h, "switch", "Remove Mail for this scheduled task"));
    assert!(!has_text(&h, "Archived CRM"));
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].mcp_server_ids, ids(&["mail"]));
}

/// ts: a legacy task cannot be edited while MCP access failed to load
#[test]
fn a_legacy_task_cannot_be_edited_while_mcp_access_failed_to_load() {
    let mut h = mount_view(vec![stored_task(None)], Err(()));
    open_legacy_brief(&mut h);
    assert!(has_text_containing(&h, "editing is unavailable until access details load"));
    let edit = h.by_key(DETAIL_EDIT).expect("the detail Edit button");
    assert!(crate::support::states(&h, "button", edit.name().unwrap_or("Edit")).iter().any(|s| s == "disabled"));
}

// Settings → Scheduled tasks.

struct SettingsHost {
    state: ScheduledSettingsPageState,
    patches: Vec<Vec<(&'static str, String)>>,
}

impl ScheduledSettingsHost for SettingsHost {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState {
        &self.state
    }
    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState {
        &mut self.state
    }
    fn scheduled_settings_set_enabled(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_mode(&mut self, _mode: ScheduledTaskMode) {}
    fn scheduled_settings_set_permission(&mut self, _permission: ScheduledTaskPermission) {}
    /// `save({ defaultMcpEnabled, ...(defaultMcpEnabled ? { defaultPermission: "full" } : {}) })`.
    fn scheduled_settings_set_default_mcp(&mut self, enabled: bool) {
        let mut patch = vec![("defaultMcpEnabled", enabled.to_string())];
        self.state.settings.default_mcp_enabled = enabled;
        if enabled {
            patch.push(("defaultPermission", "full".to_owned()));
            self.state.settings.default_permission = ScheduledTaskPermission::Full;
        }
        self.patches.push(patch);
    }
    fn scheduled_settings_set_default_notify(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_timezone(&mut self, _tz: String) {}
    fn scheduled_settings_set_check_backs(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_keep_awake(&mut self, _enabled: bool) {}
    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, _enabled: bool) {}
    fn scheduled_settings_open_tasks_view(&mut self) {}
    fn scheduled_settings_retry(&mut self) {}
}

fn settings_view(s: &SettingsHost, _cx: &mut Cx<SettingsHost>) -> El {
    let look = ScheduledLook::new(Pal::fallback(aiden_theme::Scheme::Light), Type::at(14.0, 13.0));
    aiden_feature_scheduled::settings_page::page(s, &look)
}

/// ts: Scheduled settings turn on default MCP access together with Full permission
#[test]
fn scheduled_settings_turn_on_default_mcp_access_together_with_full_permission() {
    let state = ScheduledSettingsPageState {
        settings: ScheduledTaskSettings {
            default_permission: ScheduledTaskPermission::ReadOnly,
            default_mcp_enabled: false,
            ..scheduled_settings()
        },
        enabled_mcp_count: 1,
        ..ScheduledSettingsPageState::default()
    };
    let mut h = Harness::mount(SettingsHost { state, patches: Vec::new() }, settings_view, (900.0, 1600.0), false);
    h.settle();
    assert!(h.click(aiden_feature_scheduled::settings_page::NEW_TASK_DEFAULTS_KEY));
    h.settle();
    let name = "Enable connector access for new scheduled tasks";
    assert!(!is_disabled(&h, "switch", name));
    assert!(!is_checked(&h, "switch", name));
    click_named(&mut h, "switch", name);
    assert!(is_checked(&h, "switch", name));
    assert_eq!(
        h.state().patches.last().cloned(),
        Some(vec![("defaultMcpEnabled", "true".to_owned()), ("defaultPermission", "full".to_owned())])
    );
}
