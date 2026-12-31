//! Rust-only: what each control of Settings → Aiden Live (`gemini-live-settings.tsx`) reports. The
//! React page's own cases are ported in `aiden-feature-settings`' `gemini_live_settings` module.

use aiden_feature_live::live_guard::LiveGuard;
use aiden_feature_live::live_preferences::LivePreferencesPatch;
use aiden_feature_live::settings::{
    AidenLiveSettingsAction, AidenLiveSettingsPageState, LiveAudioDevice, LiveAudioDevices, aiden_live_settings_page,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{click_key, guard_of_key, has_text, is_checked, is_disabled, node_by_key_any, subtree_text, test_look};

struct PageApp {
    page: AidenLiveSettingsPageState,
    actions: Vec<AidenLiveSettingsAction>,
}

fn view(s: &PageApp, _cx: &mut Cx<PageApp>) -> El {
    let (p, t) = test_look();
    aiden_live_settings_page(
        &s.page,
        |s: &mut PageApp| &mut s.page,
        // The host shows what it saved.
        |s: &mut PageApp, action| {
            match action {
                AidenLiveSettingsAction::SetEnabled(on) => s.page.enabled = on,
                AidenLiveSettingsAction::SetAppControl(on) => s.page.app_control = on,
                _ => {}
            }
            s.actions.push(action);
        },
        None,
        &aiden_ui::Motion::new(true),
        &p,
        &t,
    )
}

fn mount(page: AidenLiveSettingsPageState) -> Harness<PageApp> {
    Harness::mount(PageApp { page, actions: Vec::new() }, view, (900.0, 2600.0), true)
}

fn device(kind: &str, id: &str, label: &str) -> LiveAudioDevice {
    LiveAudioDevice { kind: kind.to_owned(), device_id: id.to_owned(), label: label.to_owned() }
}

#[test]
fn each_switch_and_button_reports_its_own_action() {
    let mut h = mount(AidenLiveSettingsPageState::default());
    // Audio devices starts folded when there is no device issue (#1136); open it to press Refresh/Test.
    click_key(&mut h, "live-audio-group");
    for key in [
        "live-chat-access-switch",
        "live-voice-phrases-toggle",
        "live-voice-approval-switch",
        "aiden-live-app-control-switch",
        "live-audio-refresh",
        "live-audio-test",
    ] {
        click_key(&mut h, key);
    }
    assert_eq!(
        h.state().actions,
        [
            AidenLiveSettingsAction::SetChatAccess(false),
            AidenLiveSettingsAction::SetVoiceApprovals(false),
            AidenLiveSettingsAction::SetAppControl(false),
            AidenLiveSettingsAction::RefreshAudio,
            AidenLiveSettingsAction::TestSpeaker,
        ]
    );
    assert!(!is_checked(&h, "aiden-live-app-control-switch"));
}

/// rust-only: gemini-live-settings.tsx:214, :257, :307: three Manage buttons, each named for its row
#[test]
fn each_manage_button_names_its_row() {
    let page = AidenLiveSettingsPageState { computer_use_supported: true, ..Default::default() };
    let mut h = mount(page);
    click_key(&mut h, "aiden-live-readiness");
    for (row, section) in [
        ("Google Live model", "providers"),
        ("Screen and Accessibility", "computerUse"),
        ("Global shortcut", "shortcut"),
    ] {
        let key =
            h.by_role("button", &format!("Manage {row}")).unwrap_or_else(|| panic!("no Manage {row}")).key().to_owned();
        click_key(&mut h, &key);
        assert_eq!(h.state().actions.last(), Some(&AidenLiveSettingsAction::Navigate(section.to_owned())));
    }
}

#[test]
fn only_the_user_may_change_what_live_controls_in_aiden() {
    let h = mount(AidenLiveSettingsPageState::default());
    assert_eq!(guard_of_key(&h, "aiden-live-app-control-switch"), Some(LiveGuard::You));
    assert_eq!(guard_of_key(&h, "live-chat-access-switch"), None, "other Live settings stay usable by voice");
}

#[test]
fn turning_live_off_leaves_only_its_own_switch() {
    let mut h = mount(AidenLiveSettingsPageState::default());
    assert!(has_text(&h, "Live readiness"));
    click_key(&mut h, "aiden-live-enabled-switch");
    assert_eq!(h.state().actions, [AidenLiveSettingsAction::SetEnabled(false)]);
    assert!(!has_text(&h, "Live readiness"));
    assert!(!has_text(&h, "Show Live in the send button"));
}

#[test]
fn devices_without_a_name_are_numbered_and_a_missing_one_cannot_be_chosen_again() {
    let mut page = AidenLiveSettingsPageState::default();
    page.audio.value = LiveAudioDevices { input: "gone".to_owned(), ..page.audio.value };
    page.audio.devices = Some(vec![
        device("audioinput", "default", "Default"),
        device("audioinput", "mic-a", ""),
        device("audioinput", "mic-b", "Desk microphone"),
        device("audiooutput", "out-a", ""),
    ]);
    let mut h = mount(page);
    let trigger = h.by_role("combobox", "Live input device").expect("the input select");
    assert_eq!(subtree_text(&h, &trigger), "Selected device unavailable");
    click_key(&mut h, "live-audio-input-select");
    for (id, label) in [("mic-a", "Microphone 1"), ("mic-b", "Desk microphone")] {
        let node = node_by_key_any(&h, &format!("live-audio-input-menu-{id}")).expect(id);
        assert_eq!(subtree_text(&h, &node), label);
    }
    assert!(is_disabled(&h, "live-audio-input-menu-gone"));
    let _ = h.click("live-audio-input-menu-gone");
    assert!(h.state().actions.is_empty(), "a missing device can't be picked");
    click_key(&mut h, "live-audio-input-menu-mic-a");
    let value = LiveAudioDevices { input: "mic-a".to_owned(), ..h.state().page.audio.value.clone() };
    assert_eq!(h.state().actions, [AidenLiveSettingsAction::SetAudioDevices(value)]);
}

#[test]
fn choosing_a_voice_reports_only_the_voice() {
    let mut h = mount(AidenLiveSettingsPageState::default());
    click_key(&mut h, "live-voice-and-look");
    let voice = h.by_role("combobox", "Live voice").expect("the voice select");
    h.click_node(&voice);
    h.settle();
    let kore = h
        .elements()
        .into_iter()
        .find(|e| e.role == "option" && e.label.as_deref() == Some("Kore · Firm"))
        .map(|info| aiden_rune_test::Node { info })
        .expect("the Kore option");
    h.click_node(&kore);
    h.settle();
    assert_eq!(h.state().actions, [AidenLiveSettingsAction::Preferences(LivePreferencesPatch::voice("Kore"))]);
}
