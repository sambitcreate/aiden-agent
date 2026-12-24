//! port-of: renderer/components/settings/gemini-live-settings.test.tsx

use aiden_feature_live::settings::{AidenLiveSettingsAction, AidenLiveSettingsPageState, aiden_live_settings_page};
use aiden_feature_scheduled::host::{ScheduledLook, ScheduledSettingsHost, ScheduledSettingsPageState};
use aiden_feature_scheduled::settings_page as scheduled_settings_page;
use aiden_feature_settings::Look;
use aiden_rune_test::{Harness, Node};
use aiden_schedule::types::{ScheduledTaskMode, ScheduledTaskPermission};
use rune::{Cx, El, col};

use crate::{has_text, states, text_under};

struct LiveSettingsTestApp {
    live: AidenLiveSettingsPageState,
    scheduled: ScheduledSettingsPageState,
    with_scheduled_tasks: bool,
    actions: Vec<AidenLiveSettingsAction>,
}

impl ScheduledSettingsHost for LiveSettingsTestApp {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState {
        &self.scheduled
    }

    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState {
        &mut self.scheduled
    }

    fn scheduled_settings_set_enabled(&mut self, enabled: bool) {
        self.scheduled.settings.enabled = enabled;
        self.live.scheduled_tasks_on = enabled;
    }

    fn scheduled_settings_set_mode(&mut self, mode: ScheduledTaskMode) {
        self.scheduled.settings.default_mode = mode;
    }

    fn scheduled_settings_set_permission(&mut self, permission: ScheduledTaskPermission) {
        self.scheduled.settings.default_permission = permission;
    }

    fn scheduled_settings_set_default_mcp(&mut self, enabled: bool) {
        self.scheduled.settings.default_mcp_enabled = enabled;
    }

    fn scheduled_settings_set_default_notify(&mut self, enabled: bool) {
        self.scheduled.settings.default_notify = enabled;
    }

    fn scheduled_settings_set_timezone(&mut self, tz: String) {
        self.scheduled.settings.default_timezone = tz;
    }

    fn scheduled_settings_set_check_backs(&mut self, _enabled: bool) {}

    fn scheduled_settings_set_keep_awake(&mut self, enabled: bool) {
        self.scheduled.keep_awake.enabled = enabled;
    }

    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, enabled: bool) {
        self.scheduled.settings.keep_awake_for_bot_routines = enabled;
    }

    fn scheduled_settings_open_tasks_view(&mut self) {}
    fn scheduled_settings_retry(&mut self) {}
}

fn view(s: &LiveSettingsTestApp, _cx: &mut Cx<LiveSettingsTestApp>) -> El {
    let look = Look::fallback(false);
    let mut root = col().w_full().fill(look.p.window_base).padding(24.0);
    if s.with_scheduled_tasks {
        let sched_look = ScheduledLook::new(look.p, look.t).with_motion(look.m);
        root = root.child(scheduled_settings_page::page(s, &sched_look));
    }
    root = root.child(aiden_live_settings_page(
        &s.live,
        |app: &mut LiveSettingsTestApp| &mut app.live,
        |app: &mut LiveSettingsTestApp, action| {
            if matches!(action, AidenLiveSettingsAction::RequestMicrophone) {
                app.live.microphone = Some("granted".to_owned());
            }
            app.actions.push(action);
        },
        &look.m,
        &look.p,
        &look.t,
    ));
    root
}

fn mount(mut live: AidenLiveSettingsPageState, with_scheduled_tasks: bool) -> Harness<LiveSettingsTestApp> {
    if live.microphone.is_none() && !live.linux_microphone {
        live.microphone = Some("granted".to_owned());
    }
    live.live_loaded = true;
    live.live_available = false;
    live.live_reason = "missing-provider".to_owned();
    live.computer_use_ready = false;
    live.computer_use_detail = "Computer Use is off.".to_owned();
    let app = LiveSettingsTestApp {
        live,
        scheduled: ScheduledSettingsPageState::default(),
        with_scheduled_tasks,
        actions: Vec::new(),
    };
    Harness::mount(app, view, (900.0, 2600.0), false)
}

fn button_under(h: &Harness<LiveSettingsTestApp>, parent: &Node, name: &str) -> Option<Node> {
    let path = &parent.info.path;
    let nested = format!("{path}/");
    h.elements()
        .into_iter()
        .find(|e| {
            (e.path == *path || e.path.starts_with(&nested)) && e.role == "button" && e.label.as_deref() == Some(name)
        })
        .map(|info| Node { info })
}

/// ts: the page keeps Aiden Live's beta mark and says how to end session access
#[test]
fn the_page_keeps_aiden_lives_beta_mark_and_says_how_to_end_session_access() {
    let h = mount(AidenLiveSettingsPageState::default(), false);
    assert!(has_text(&h, "Beta"));
    assert!(has_text(&h, "Stop Live to end session access."));
}

/// ts: Actions offers the two rows that do something, not a static statement
#[test]
fn actions_offers_the_two_rows_that_do_something_not_a_static_statement() {
    let h = mount(AidenLiveSettingsPageState::default(), false);
    assert!(h.by_role("group", "Scheduled tasks").is_some());
    assert!(h.by_role("group", "Global shortcut").is_some());
}

/// ts: with Aiden Live off, only the switch remains
#[test]
fn with_aiden_live_off_only_the_switch_remains() {
    let live = AidenLiveSettingsPageState { enabled: false, ..AidenLiveSettingsPageState::default() };
    let h = mount(live, false);
    assert!(h.by_role("switch", "Aiden Live").is_some());
    assert!(h.by_role("group", "Scheduled tasks").is_none());
    assert!(!has_text(&h, "Live readiness"));
    assert!(!has_text(&h, "Audio devices"));
}

/// ts: Screen and Accessibility is a readiness row only where this computer offers Computer Use
#[test]
fn screen_and_accessibility_is_a_readiness_row_only_where_this_computer_offers_computer_use() {
    let live = AidenLiveSettingsPageState {
        gemini_live_supported: true,
        computer_use_supported: true,
        ..AidenLiveSettingsPageState::default()
    };
    let h = mount(live, false);
    let offered = h.by_role("group", "Screen and Accessibility").expect("Screen and Accessibility row");
    assert!(button_under(&h, &offered, "Manage").is_some());
    assert!(text_under(&h, &offered).contains("Needs attention"));

    let without_cu = AidenLiveSettingsPageState {
        gemini_live_supported: true,
        computer_use_supported: false,
        ..AidenLiveSettingsPageState::default()
    };
    let h2 = mount(without_cu, false);
    assert!(h2.by_role("group", "Microphone").is_some());
    assert!(h2.by_role("group", "Screen and Accessibility").is_none());
}

/// ts: a microphone the host can't report on is not shown as a problem
#[test]
fn a_microphone_the_host_cant_report_on_is_not_shown_as_a_problem() {
    let live =
        AidenLiveSettingsPageState { microphone: Some("unknown".to_owned()), ..AidenLiveSettingsPageState::default() };
    let mut h = mount(live, false);
    let row = h.by_role("group", "Microphone").expect("Microphone row");
    let text = text_under(&h, &row);
    assert!(text.contains("Not checked"), "got: {text}");
    assert!(!text.contains("Needs attention"), "got: {text}");

    let allow = button_under(&h, &row, "Allow").expect("Allow button");
    assert!(h.click(allow.key()));
    let row_after = h.by_role("group", "Microphone").expect("Microphone row after allow");
    assert!(text_under(&h, &row_after).contains("Ready"));

    let denied_live =
        AidenLiveSettingsPageState { microphone: Some("denied".to_owned()), ..AidenLiveSettingsPageState::default() };
    let h_denied = mount(denied_live, false);
    let denied = h_denied.by_role("group", "Microphone").expect("Microphone row when denied");
    assert!(text_under(&h_denied, &denied).contains("Needs attention"));
}

/// ts: on Linux the microphone is ready with nothing to allow, since Linux has no app permission for it
#[test]
fn on_linux_the_microphone_is_ready_with_nothing_to_allow_since_linux_has_no_app_permission_for_it() {
    let live = AidenLiveSettingsPageState {
        gemini_live_supported: true,
        linux_microphone: true,
        microphone: Some("unknown".to_owned()),
        ..AidenLiveSettingsPageState::default()
    };
    let h = mount(live, false);
    let row = h.by_role("group", "Microphone").expect("Microphone row");
    let text = text_under(&h, &row);
    assert!(text.contains("Ready"), "got: {text}");
    assert!(text.contains("Linux doesn’t ask apps for microphone permission"), "got: {text}");
    assert!(button_under(&h, &row, "Allow").is_none());
    assert!(!text.contains("Not checked"));
}

/// ts: Scheduled tasks reads On on a fresh install and follows the Scheduled tasks switch
#[test]
fn scheduled_tasks_reads_on_on_a_fresh_install_and_follows_the_scheduled_tasks_switch() {
    let mut h = mount(AidenLiveSettingsPageState::default(), true);
    let row = h.by_role("group", "Scheduled tasks").expect("Scheduled tasks row");
    assert!(text_under(&h, &row).contains("On"));

    let toggle = h.by_role("switch", "Enable scheduled tasks").expect("Enable scheduled tasks switch");
    assert!(states(&h, toggle.key()).iter().any(|s| s == "checked"));
    assert!(!states(&h, toggle.key()).iter().any(|s| s == "disabled"));
    assert!(h.click(toggle.key()));

    let row_after = h.by_role("group", "Scheduled tasks").expect("Scheduled tasks row after toggle");
    let text_after = text_under(&h, &row_after);
    assert!(text_after.contains("Off"), "got: {text_after}");
    assert!(!text_after.contains(" On"), "got: {text_after}");
}
