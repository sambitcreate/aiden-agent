//! port-of: renderer/components/settings/gemini-live-settings.test.tsx

use aiden_feature_live::settings::{
    AidenLiveSettingsAction, AidenLiveSettingsPageState, LiveAudioDevice, LiveAudioDevices, aiden_live_settings_page,
};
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
            match &action {
                AidenLiveSettingsAction::RequestMicrophone => app.live.microphone = Some("granted".to_owned()),
                AidenLiveSettingsAction::SetVoiceApprovals(on) => app.live.voice_approvals = *on,
                AidenLiveSettingsAction::SetAudioDevices(devices) => app.live.audio.value = devices.clone(),
                _ => {}
            }
            app.live.sync_folds();
            app.actions.push(action);
        },
        None,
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
    mount_page(live, with_scheduled_tasks)
}

fn mount_page(mut live: AidenLiveSettingsPageState, with_scheduled_tasks: bool) -> Harness<LiveSettingsTestApp> {
    live.sync_folds();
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

fn granted() -> AidenLiveSettingsPageState {
    AidenLiveSettingsPageState {
        gemini_live_supported: true,
        microphone: Some("granted".to_owned()),
        ..AidenLiveSettingsPageState::default()
    }
}

fn device(kind: &str, id: &str, label: &str) -> LiveAudioDevice {
    LiveAudioDevice { kind: kind.to_owned(), device_id: id.to_owned(), label: label.to_owned() }
}

/// The page with these saved devices and this listing (`None` while it runs).
fn mount_audio(input: &str, output: &str, devices: Option<Vec<LiveAudioDevice>>) -> Harness<LiveSettingsTestApp> {
    let mut live = granted();
    live.audio.value = LiveAudioDevices { input: input.to_owned(), output: output.to_owned() };
    live.audio.devices = devices;
    mount(live, false)
}

/// `<details open>` of the fold named `title`, and what its summary row says.
fn fold(h: &Harness<LiveSettingsTestApp>, title: &str) -> (bool, String) {
    let summary = h
        .elements()
        .into_iter()
        .find(|e| e.role == "button" && !e.inert && e.label.as_deref().is_some_and(|l| l.starts_with(title)))
        .map(|info| Node { info })
        .unwrap_or_else(|| panic!("the {title} fold"));
    let open = states(h, summary.key()).iter().any(|s| s == "expanded");
    (open, text_under(h, &summary))
}

/// rust-only: Live readiness folds with a Ready badge when required checks pass, and opens when attention is needed
#[test]
fn live_readiness_folds_with_a_ready_badge_when_required_checks_pass_and_opens_when_attention_is_needed() {
    let ready = AidenLiveSettingsPageState {
        live_loaded: true,
        live_available: true,
        live_reason: "available".to_owned(),
        live_model: Some("gemini-2.5-flash-native-audio".to_owned()),
        // Computer Use is optional: without it the fold still reads Ready.
        computer_use_supported: true,
        ..granted()
    };
    let (open, summary) = fold(&mount_page(ready.clone(), false), "Live readiness");
    assert!(!open);
    assert!(summary.contains("Ready"), "got: {summary}");
    assert!(
        summary.contains("gemini-2.5-flash-native-audio · Microphone ready · Screen access optional"),
        "got: {summary}"
    );

    let (open, summary) = fold(&mount(granted(), false), "Live readiness");
    assert!(open);
    assert!(summary.contains("Needs attention"), "got: {summary}");
    assert!(summary.contains("Google Live model needed · Microphone ready"), "got: {summary}");

    let (open, summary) = fold(&mount_page(AidenLiveSettingsPageState::default(), false), "Live readiness");
    assert!(!open, "nothing is known to be wrong yet");
    assert!(summary.contains("Checking Google Live model and microphone…"), "got: {summary}");

    let unasked = AidenLiveSettingsPageState { microphone: Some("unknown".to_owned()), ..ready.clone() };
    let (_, summary) = fold(&mount_page(unasked, false), "Live readiness");
    assert!(summary.contains("Not checked") && summary.contains("Microphone not checked"), "got: {summary}");
    let denied = AidenLiveSettingsPageState { microphone: Some("denied".to_owned()), ..ready };
    let (_, summary) = fold(&mount_page(denied, false), "Live readiness");
    assert!(summary.contains("Microphone needs attention"), "got: {summary}");
}

/// rust-only: Permissions consolidates chat, voice approval, and app control switches, while Audio devices and Voice and look fold
#[test]
fn permissions_consolidates_the_switches_while_audio_devices_and_voice_and_look_fold() {
    let mut h = mount_audio("default", "default", Some(Vec::new()));
    let permissions = h.by_key("aiden-live-permissions").expect("the Permissions group");
    let nested = format!("{}/", permissions.info.path);
    for name in ["Let Live use the open chat", "Answer approvals by voice", "Let Live move through Aiden"] {
        let switch = h.by_role("switch", name).expect(name);
        assert!(switch.info.path.starts_with(&nested), "{name} sits in Permissions");
    }
    assert!(has_text(&h, "Allow and deny phrases in 11 languages"));
    let approvals = h.by_role("switch", "Answer approvals by voice").expect("the switch");
    assert!(h.click(approvals.key()));
    h.settle();
    assert!(!has_text(&h, "Allow and deny phrases in 11 languages"));

    let (open, summary) = fold(&h, "Audio devices");
    assert!(!open && summary.contains("Input: System default · Output: System default"), "got: {summary}");
    let (open, summary) = fold(&h, "Voice and look");
    assert!(!open && summary.contains("Puck · 1× · Spectrum"), "got: {summary}");
}

/// rust-only: Audio devices opens automatically when listing audio devices fails
#[test]
fn audio_devices_opens_automatically_when_listing_audio_devices_fails() {
    let mut live = granted();
    live.audio.devices = Some(Vec::new());
    live.audio.error = Some("Could not list audio devices. Check microphone permission, then refresh.".to_owned());
    let h = mount(live, false);
    assert!(fold(&h, "Audio devices").0);
    let alert = h.all_by_role("alert").pop().expect("the alert");
    let details = h.by_key("live-audio-group").expect("the fold");
    assert!(!alert.info.path.starts_with(&format!("{}/", details.info.path)), "the alert stays outside the fold");
}

/// rust-only: Audio devices stays folded without a false alarm while enumeration settles
#[test]
fn audio_devices_stays_folded_without_a_false_alarm_while_enumeration_settles() {
    let mut h = mount_audio("fixture-mic", "default", None);
    let (open, summary) = fold(&h, "Audio devices");
    assert!(!open && !summary.contains("Needs attention"), "got: {summary}");
    assert!(summary.contains("Input: Checking device… · Output: System default"), "got: {summary}");

    h.update(|s, _| {
        s.live.audio.devices = Some(vec![device("audioinput", "fixture-mic", "Fixture mic")]);
        s.live.sync_folds();
    });
    h.settle();
    let (open, summary) = fold(&h, "Audio devices");
    assert!(!open && !summary.contains("Needs attention"), "got: {summary}");
    assert!(summary.contains("Input: Fixture mic · Output: System default"), "got: {summary}");
}

/// rust-only: Audio devices treats hidden device IDs as permission-limited instead of unavailable
#[test]
fn audio_devices_treats_hidden_device_ids_as_permission_limited_instead_of_unavailable() {
    let h = mount_audio("fixture-mic", "default", Some(vec![device("audioinput", "", "")]));
    let (open, summary) = fold(&h, "Audio devices");
    assert!(!open && !summary.contains("Needs attention"), "got: {summary}");
    assert!(summary.contains("Input: Saved device · Output: System default"), "got: {summary}");
    assert!(has_text(&h, "Device names aren’t available"));
}

/// rust-only: Audio devices opens with attention when only system-default output is supported
#[test]
fn audio_devices_opens_with_attention_when_only_system_default_output_is_supported() {
    let mut live = granted();
    live.audio.value.output = "fixture-speaker".to_owned();
    live.audio.devices = Some(vec![device("audiooutput", "fixture-speaker", "Fixture speaker")]);
    live.audio.output_supported = false;
    let mut h = mount(live, false);
    let (open, summary) = fold(&h, "Audio devices");
    assert!(open && summary.contains("Needs attention"), "got: {summary}");
    assert!(summary.contains("Input: System default · Output: System default only"), "got: {summary}");
    let output = h.by_role("combobox", "Live output device").expect("the output select");
    assert!(text_under(&h, &output).contains("System default only"));
    assert!(has_text(&h, "This runtime supports system-default output only."));

    assert!(h.click(output.key()));
    h.settle();
    assert!(h.click("live-audio-output-menu-default"));
    h.settle();
    let (open, summary) = fold(&h, "Audio devices");
    assert!(!summary.contains("Needs attention"), "got: {summary}");
    assert!(open, "the group stays open under the person's hand");
}

/// rust-only: a devicechange failure after Audio devices is closed still shows its alert outside the fold
#[test]
fn a_devicechange_failure_after_audio_devices_is_closed_still_shows_its_alert_outside_the_fold() {
    let mut h = mount_audio("default", "default", Some(Vec::new()));
    for open in [true, false] {
        assert!(h.click("live-audio-group"));
        h.settle();
        assert_eq!(fold(&h, "Audio devices").0, open);
    }
    h.update(|s, _| {
        s.live.audio.error =
            Some("Could not list audio devices. Check microphone permission, then refresh.".to_owned());
        s.live.sync_folds();
    });
    h.settle();
    let alert = h.all_by_role("alert").pop().expect("the alert");
    assert!(text_under(&h, &alert).contains("Could not list audio devices"));
    assert!(!fold(&h, "Audio devices").0, "a fold the person closed stays closed");
}

/// rust-only: Live audio device pickers expose the selected device name in a keyboard-focus Tooltip
#[test]
fn live_audio_device_pickers_expose_the_selected_device_name_in_a_tooltip() {
    let mut h = mount_audio("default", "default", Some(Vec::new()));
    assert!(h.click("live-audio-group"));
    h.settle();
    // Rune draws `help` as the element's tooltip and tells a screen reader the same words.
    let select = h.by_role("combobox", "Live input device").expect("the input select");
    assert_eq!(select.info.help.as_deref(), Some("System default"));
}
