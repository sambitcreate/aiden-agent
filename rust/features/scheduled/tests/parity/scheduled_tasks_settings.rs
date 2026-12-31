//! port-of: renderer/components/settings/scheduled-tasks-settings.test.tsx

use aiden_feature_scheduled::host::{
    KeepAwakeStatusView, ScheduledLook, ScheduledSaveError, ScheduledSettingChange, ScheduledSettingsHost,
    ScheduledSettingsPageState,
};
use aiden_feature_scheduled::settings_page::{
    NEW_TASK_DEFAULTS_KEY, TIMEZONE_KEY, keep_awake_status_line, overlays, page,
};
use aiden_rune_test::Harness;
use aiden_schedule::types::{ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskSettings};
use aiden_ui::{Pal, Type};

struct MockSettingsHost {
    state: ScheduledSettingsPageState,
    patches: Vec<String>,
    /// Why the next delete, Default timezone or Bot routine keep-awake save fails.
    refuses: Option<&'static str>,
}

impl MockSettingsHost {
    fn new(keep_awake: KeepAwakeStatusView) -> Self {
        Self {
            state: ScheduledSettingsPageState { keep_awake, ..ScheduledSettingsPageState::default() },
            patches: Vec::new(),
            refuses: None,
        }
    }
}

impl ScheduledSettingsHost for MockSettingsHost {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState {
        &self.state
    }
    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState {
        &mut self.state
    }
    fn scheduled_settings_set_enabled(&mut self, enabled: bool) {
        self.state.settings.enabled = enabled;
        self.patches.push(format!("enabled:{enabled}"));
    }
    fn scheduled_settings_set_mode(&mut self, mode: ScheduledTaskMode) {
        self.state.settings.default_mode = mode;
    }
    fn scheduled_settings_set_permission(&mut self, permission: ScheduledTaskPermission) {
        self.state.settings.default_permission = permission;
        if permission == ScheduledTaskPermission::ReadOnly {
            self.state.settings.default_mcp_enabled = false;
        }
    }
    fn scheduled_settings_set_default_mcp(&mut self, enabled: bool) {
        self.state.settings.default_mcp_enabled = enabled;
        if enabled {
            self.state.settings.default_permission = ScheduledTaskPermission::Full;
        }
    }
    fn scheduled_settings_set_default_notify(&mut self, enabled: bool) {
        self.state.settings.default_notify = enabled;
    }
    fn scheduled_settings_set_timezone(&mut self, tz: String) {
        self.patches.push(format!("timezone:{tz}"));
        if let Some(cause) = self.refuses.take() {
            self.state.save_error = Some(ScheduledSaveError::new(ScheduledSettingChange::Timezone(tz), cause));
            return;
        }
        self.state.settings.default_timezone = tz;
    }
    fn scheduled_settings_set_check_backs(&mut self, enabled: bool) {
        self.state.settings.chat_check_backs = enabled;
    }
    fn scheduled_settings_set_keep_awake(&mut self, enabled: bool) {
        self.state.settings.keep_awake_while_working = enabled;
        self.state.keep_awake.enabled = enabled;
        self.patches.push(format!("keepAwake:{enabled}"));
    }
    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, enabled: bool) {
        self.patches.push(format!("keepAwakeForBotRoutines:{enabled}"));
        if let Some(cause) = self.refuses.take() {
            let change = ScheduledSettingChange::KeepAwakeForBotRoutines(enabled);
            self.state.save_error = Some(ScheduledSaveError::new(change, cause));
            return;
        }
        self.state.settings.keep_awake_for_bot_routines = enabled;
    }
    fn scheduled_settings_open_tasks_view(&mut self) {}
    fn scheduled_settings_retry(&mut self) {}
    fn scheduled_settings_delete_task(&mut self, task_id: String) -> Result<(), String> {
        if let Some(cause) = self.refuses.take() {
            return Err(cause.to_owned());
        }
        self.state.tasks.retain(|task| task.id != task_id);
        Ok(())
    }
}

fn look() -> ScheduledLook {
    ScheduledLook::new(Pal::fallback(aiden_theme::Scheme::Light), Type::at(14.0, 13.0))
}

fn has_text(h: &Harness<MockSettingsHost>, needle: &str) -> bool {
    h.elements().iter().any(|n| n.text.as_deref().is_some_and(|t| t.contains(needle)))
}

fn view(s: &MockSettingsHost, _cx: &mut rune::Cx<MockSettingsHost>) -> rune::El {
    page(s, &look())
}

fn mount(status: KeepAwakeStatusView) -> Harness<MockSettingsHost> {
    let mut h = Harness::mount(MockSettingsHost::new(status), view, (720.0, 1600.0), false);
    h.settle();
    h
}

const KEEP_AWAKE: &str = "Keep this computer awake while Aiden works";

/// The texts inside the keep-awake row (`within(row)`).
fn row_texts(h: &Harness<MockSettingsHost>) -> Vec<String> {
    crate::support::subtree_texts(h, "sched-keep-awake-row")
}

/// ts: While you're away follows Background execution and turning keep-awake off saves false
#[test]
fn while_youre_away_follows_background_execution_and_turning_keep_awake_off_saves_false() {
    let mut h = mount(KeepAwakeStatusView::default());
    let groups: Vec<String> = h
        .all_by_role("heading")
        .iter()
        .filter_map(|n| n.name().map(str::to_owned))
        .filter(|name| ["Background execution", "While you're away", "Current tasks"].contains(&name.as_str()))
        .collect();
    assert_eq!(groups[..2], ["Background execution", "While you're away"]);
    assert!(h.by_role("group", KEEP_AWAKE).is_some());
    assert!(row_texts(&h).iter().any(|t| t.contains("closing a laptop's lid still puts it to sleep")));
    assert!(row_texts(&h).iter().any(|t| t == "Not needed right now"));
    // On by default.
    assert!(crate::support::is_checked(&h, "switch", KEEP_AWAKE));
    crate::support::click_named(&mut h, "switch", KEEP_AWAKE);
    assert_eq!(h.state().patches, vec!["keepAwake:false"]);
    assert!(!h.state().state.settings.keep_awake_while_working);
    assert!(!crate::support::is_checked(&h, "switch", KEEP_AWAKE));
}

/// ts: the live line follows main's pushes
#[test]
fn the_live_line_follows_mains_pushes() {
    let mut h = mount(KeepAwakeStatusView::default());
    assert!(row_texts(&h).iter().any(|t| t == "Not needed right now"));
    h.update(|s, _| {
        s.state.keep_awake.holding = true;
        s.state.keep_awake.counts.insert("chat".to_owned(), 1);
    });
    h.settle();
    assert!(row_texts(&h).iter().any(|t| t == "Keeping awake: 1 chat working"), "{:?}", row_texts(&h));
    assert_eq!(keep_awake_status_line(&h.state().state.keep_awake).as_deref(), Some("Keeping awake: 1 chat working"));
}

/// ts: a host that can't keep itself awake shows no keep-awake row
#[test]
fn a_host_that_cant_keep_itself_awake_shows_no_keep_awake_row() {
    let h = mount(KeepAwakeStatusView { supported: false, ..KeepAwakeStatusView::default() });
    assert!(has_text(&h, "Background execution"));
    assert!(h.by_role("group", KEEP_AWAKE).is_none());
}

/// Types `zone` into Default timezone and leaves the field.
fn set_timezone(h: &mut Harness<MockSettingsHost>, zone: &str) {
    if h.by_key(TIMEZONE_KEY).is_none() {
        assert!(h.click(NEW_TASK_DEFAULTS_KEY));
        h.settle();
    }
    h.focus(TIMEZONE_KEY);
    h.settle();
    h.update(|s, _| s.state.timezone_edit = rune::TextEdit::new(zone.to_owned()));
    h.press("Enter");
    h.settle();
}

/// The saved settings arrive changed.
fn set_defaults(h: &mut Harness<MockSettingsHost>, change: impl FnOnce(&mut ScheduledTaskSettings)) {
    h.update(|s, _| {
        let mut saved = s.state.settings.clone();
        change(&mut saved);
        s.state.show_settings(saved);
    });
    h.settle();
}

/// ts: New task defaults folds with a live summary, preserves half-filled timezone, and opens automatically on Full permission
/// main: New task defaults folds with a live summary, preserves half-filled timezone, and opens
/// automatically on Full permission (scheduled-tasks-settings.test.tsx:98)
#[test]
fn new_task_defaults_folds_with_a_live_summary_preserves_half_filled_timezone_and_opens_on_full_permission() {
    let says = |h: &Harness<MockSettingsHost>, summary: &str, open: bool| {
        let name = format!("New task defaults {summary}");
        assert!(h.by_role("button", &name).is_some(), "the card says {summary}");
        assert_eq!(h.by_key(TIMEZONE_KEY).is_some(), open, "{summary}");
    };
    let mut h = mount(KeepAwakeStatusView::default());
    set_defaults(&mut h, |saved| saved.default_timezone = "UTC".to_owned());
    says(&h, "Ask Aiden · Read-only · UTC", false);

    assert!(h.click(NEW_TASK_DEFAULTS_KEY));
    h.settle();
    h.update(|s, _| s.state.timezone_edit = rune::TextEdit::new("America/Los"));
    for open in [false, true] {
        assert!(h.click(NEW_TASK_DEFAULTS_KEY));
        h.settle();
        says(&h, "Ask Aiden · Read-only · America/Los", open);
    }
    assert_eq!(h.state().state.timezone_edit.text, "America/Los");

    // A task that may change things, or connectors that did not load, open it by themselves.
    let mut h = mount(KeepAwakeStatusView::default());
    set_defaults(&mut h, |saved| {
        saved.default_mode = ScheduledTaskMode::Script;
        saved.default_permission = ScheduledTaskPermission::Full;
        saved.default_timezone = "America/New_York".to_owned();
    });
    says(&h, "Run script · Full · America/New_York", true);
    set_defaults(&mut h, |saved| saved.default_permission = ScheduledTaskPermission::ReadOnly);
    says(&h, "Run script · Read-only · America/New_York", true);

    let mut h = mount(KeepAwakeStatusView::default());
    h.update(|s, _| s.state.mcp_unavailable = true);
    set_defaults(&mut h, |saved| saved.default_timezone = String::new());
    says(&h, "Ask Aiden · Read-only", true);
}

/// ts: clearing Default timezone shows inline validation feedback and valid changes save cleanly
#[test]
fn clearing_default_timezone_shows_inline_validation_feedback_and_valid_changes_save_cleanly() {
    let mut h = mount(KeepAwakeStatusView::default());
    h.update(|s, _| s.state.settings.default_timezone = "UTC".to_owned());
    set_timezone(&mut h, "   ");
    let alert = h.all_by_role("alert").pop().expect("the validation feedback");
    assert!(crate::support::subtree_texts(&h, alert.key()).iter().any(|t| t.contains("Enter an IANA timezone")));
    assert!(h.state().patches.is_empty());

    set_timezone(&mut h, "America/New_York");
    assert_eq!(h.state().patches, ["timezone:America/New_York"]);
    assert!(h.all_by_role("alert").is_empty());
    assert!(!has_text(&h, "Saved"), "settings saves do not add a success label");
}

/// ts: a timezone change made while another scheduled save is in flight queues instead of being dropped
/// Rust-only: main's "a timezone change made while another scheduled save is in flight queues
/// instead of being dropped" (`scheduled-tasks-settings.test.tsx:120`), which came after v0.72.
///
/// A save is one synchronous write here, so there is nothing to wait for; what holds is main's
/// outcome: both changes are saved, in order, and neither undoes the other.
#[test]
fn a_timezone_typed_right_after_another_change_is_saved_as_well() {
    let mut h = mount(KeepAwakeStatusView::default());
    h.update(|s, _| s.state.settings.default_timezone = "UTC".to_owned());
    crate::support::click_named(&mut h, "switch", "Enable scheduled tasks");
    set_timezone(&mut h, "America/New_York");
    assert_eq!(h.state().patches, ["enabled:false", "timezone:America/New_York"]);
    assert!(!crate::support::is_checked(&h, "switch", "Enable scheduled tasks"));
    assert_eq!(h.state().state.settings.default_timezone, "America/New_York");
    assert!(h.all_by_role("alert").is_empty());
}

/// Rust-only: the page's `SettingsSaveBanner`, which the React suite only covers through the app.
#[test]
fn a_change_that_does_not_save_waits_in_the_banner_for_retry() {
    let mut h = mount(KeepAwakeStatusView::default());
    h.update(|s, _| {
        s.state.settings.default_timezone = "UTC".to_owned();
        s.refuses = Some("Disk full");
    });
    set_timezone(&mut h, "Europe/Paris");
    assert!(has_text(&h, "Couldn’t save the default timezone. Disk full"));
    crate::support::click_named(&mut h, "button", "Retry");
    assert_eq!(h.state().patches, ["timezone:Europe/Paris", "timezone:Europe/Paris"]);
    assert_eq!(h.state().state.settings.default_timezone, "Europe/Paris");
    assert!(h.all_by_role("alert").is_empty());
}

/// main: renderer/components/settings/scheduled-tasks-settings.tsx:322-338
#[test]
fn keep_awake_for_bot_routines_shows_only_while_keep_awake_is_on() {
    let label = "Keep awake for upcoming Bot routines";
    let mut h = mount(KeepAwakeStatusView::default());
    assert!(!h.state().state.settings.keep_awake_for_bot_routines, "off until it is chosen");
    crate::support::click_named(&mut h, "switch", label);
    assert_eq!(h.state().patches, ["keepAwakeForBotRoutines:true"]);
    assert!(crate::support::is_checked(&h, "switch", label));

    crate::support::click_named(&mut h, "switch", "Keep this computer awake while Aiden works");
    assert!(h.by_role("switch", label).is_none(), "it does nothing without the main switch");
    h.update(|s, _| {
        s.state.settings.keep_awake_while_working = true;
        s.state.keep_awake.supported = false;
    });
    h.settle();
    assert!(h.by_role("switch", label).is_none(), "nor on a computer that can't be kept awake");
}

/// The routine switch retries as itself: main's `SettingsSaveBanner` saves the failed patch again
/// (scheduled-tasks-settings.tsx:91-95).
#[test]
fn a_bot_routine_keep_awake_change_that_does_not_save_can_be_retried() {
    const ROUTINES: &str = "Keep awake for upcoming Bot routines";
    let mut h = mount(KeepAwakeStatusView::default());
    h.update(|s, _| s.refuses = Some("Disk full"));
    crate::support::click_named(&mut h, "switch", ROUTINES);
    assert!(has_text(&h, "Couldn’t update scheduled task settings. Disk full"));
    assert!(!crate::support::is_checked(&h, "switch", ROUTINES));
    crate::support::click_named(&mut h, "button", "Retry");
    assert_eq!(h.state().patches, ["keepAwakeForBotRoutines:true", "keepAwakeForBotRoutines:true"]);
    assert!(crate::support::is_checked(&h, "switch", ROUTINES));
    assert!(h.all_by_role("alert").is_empty());
}

/// ts: Delete scheduled task AlertDialog stays open while deleting and surfaces an inline alert on failure
#[test]
fn deleting_a_scheduled_task_stays_open_until_it_is_deleted_and_says_why_it_is_not() {
    const QUESTION: &str = "Delete this scheduled task?";
    let mut host = MockSettingsHost::new(KeepAwakeStatusView::default());
    host.refuses = Some("Schedule locked");
    host.state.tasks =
        vec![ScheduledTask { id: "nightly".into(), name: "Nightly summary".into(), ..ScheduledTask::default() }];
    let both = |s: &MockSettingsHost, _: &mut rune::Cx<MockSettingsHost>| {
        let over = |el| rune::el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(el);
        let questions = overlays(s, &look().with_viewport((720.0, 1600.0)));
        rune::el().w_full().h_full().child(page(s, &look())).children(questions.into_iter().map(over))
    };
    let mut h = Harness::mount(host, both, (720.0, 1600.0), false);
    crate::support::click_named(&mut h, "button", "Delete Nightly summary");

    // While the delete runs the question can't be pressed again or left.
    h.update(|s, _| s.state.remove_dialog.busy = true);
    assert!(crate::support::is_disabled(&h, "button", "Deleting…"));
    h.press("Escape");
    assert!(h.by_role("alertdialog", QUESTION).is_some());
    h.update(|s, _| s.state.remove_dialog.busy = false);

    crate::support::click_named(&mut h, "button", "Delete");
    assert!(h.by_role("alertdialog", QUESTION).is_some());
    assert!(h.by_role("alert", "Couldn’t delete this scheduled task: Schedule locked").is_some());
    crate::support::click_named(&mut h, "button", "Try again");
    assert!(h.by_role("alertdialog", QUESTION).is_none());
    assert!(h.state().state.tasks.is_empty());
}
