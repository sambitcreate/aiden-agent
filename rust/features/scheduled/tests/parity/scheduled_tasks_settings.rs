//! port-of: renderer/components/settings/scheduled-tasks-settings.test.tsx

use aiden_feature_scheduled::host::{
    KeepAwakeStatusView, ScheduledLook, ScheduledSettingsHost, ScheduledSettingsPageState,
};
use aiden_feature_scheduled::settings_page::{keep_awake_status_line, page};
use aiden_rune_test::Harness;
use aiden_schedule::types::{ScheduledTaskMode, ScheduledTaskPermission};
use aiden_ui::{Pal, Type};

struct MockSettingsHost {
    state: ScheduledSettingsPageState,
    patches: Vec<String>,
}

impl MockSettingsHost {
    fn new(keep_awake: KeepAwakeStatusView) -> Self {
        Self {
            state: ScheduledSettingsPageState { keep_awake, ..ScheduledSettingsPageState::default() },
            patches: Vec::new(),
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
        self.state.settings.keep_awake_for_bot_routines = enabled;
        self.patches.push(format!("keepAwakeForBotRoutines:{enabled}"));
    }
    fn scheduled_settings_open_tasks_view(&mut self) {}
    fn scheduled_settings_retry(&mut self) {}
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

/// main: renderer/components/settings/scheduled-tasks-settings.tsx:322-338
#[test]
fn keep_awake_for_bot_routines_shows_only_while_keep_awake_is_on() {
    let label = "Keep awake for upcoming Bot routines";
    let mut h = Harness::mount(MockSettingsHost::new(KeepAwakeStatusView::default()), view, (900.0, 1600.0), false);
    h.settle();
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
