//! port-of: renderer/components/settings/app-control-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::app_controls::{self, POLICY_TRIGGER_KEY, REMOTE_SWITCH_KEY};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_json::{Object, Value};
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsCapabilities, SettingsSection};
use rune::{Cx, El, col};

use crate::{states, text_under};

fn mount_app_controls(mut stored: Object) -> Harness<FakeSettingsHost> {
    if !stored.contains_key("appControlPolicy") {
        stored.insert("appControlPolicy", Value::from("safe"));
    }
    if !stored.contains_key("remoteAppControlsEnabled") {
        stored.insert("remoteAppControlsEnabled", Value::Bool(false));
    }
    let mut host = FakeSettingsHost::new(SettingsSection::AppControls);
    host.capabilities = SettingsCapabilities {
        ported: SectionSet::of(&[SettingsSection::Approvals, SettingsSection::AppControls]),
        ..SettingsCapabilities::v0_1()
    };
    host.set_stored(stored);

    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col()
            .w_full()
            .h_full()
            .fill(look.p.window_base)
            .padding(24.0)
            .child(app_controls::page(s, &look))
            .children(app_controls::overlays(s, &look))
    }

    Harness::mount(host, view, (900.0, 900.0), false)
}

/// ts: changing the policy saves it
#[test]
fn changing_the_policy_saves_it() {
    let mut h = mount_app_controls(Object::new());
    let trigger = h.by_role("combobox", "Agent app actions").expect("Agent app actions combobox");
    assert!(
        text_under(&h, &trigger).contains("Safe controls"),
        "initial policy reads Safe controls: {}",
        text_under(&h, &trigger)
    );
    h.click(POLICY_TRIGGER_KEY);
    let current = h.by_role("option", "Safe controls").expect("Safe controls option");
    h.click(current.key());
    assert!(h.state().settings_saves.is_empty(), "the policy already chosen");
    h.click(POLICY_TRIGGER_KEY);
    let ask_opt = h.by_role("option", "Ask every time").expect("Ask every time option");
    h.click(ask_opt.key());

    assert!(
        h.state().settings_saves.iter().any(|p| p.get("appControlPolicy").and_then(Value::as_str) == Some("ask")),
        "settings:set called with appControlPolicy: ask ({:?})",
        h.state().settings_saves
    );
    let trigger_after = h.by_role("combobox", "Agent app actions").expect("combobox after save");
    assert!(
        text_under(&h, &trigger_after).contains("Ask every time"),
        "combobox now reads Ask every time: {}",
        text_under(&h, &trigger_after)
    );
}

/// ts: paired-device controls turn on only after the confirmation
#[test]
fn paired_device_controls_turn_on_only_after_the_confirmation() {
    let mut h = mount_app_controls(Object::new());
    assert!(h.by_role("switch", "Paired-device chat controls").is_some());
    h.click(REMOTE_SWITCH_KEY);
    assert!(h.state().settings_saves.is_empty(), "clicking switch on opens confirmation without saving yet");
    let allow = h.by_role("button", "Allow chat controls").expect("Allow chat controls button");
    h.click(allow.key());
    assert!(
        h.state()
            .settings_saves
            .iter()
            .any(|p| p.get("remoteAppControlsEnabled").and_then(Value::as_bool) == Some(true)),
        "settings:set called with remoteAppControlsEnabled: true ({:?})",
        h.state().settings_saves
    );
    assert!(states(&h, REMOTE_SWITCH_KEY).iter().any(|s| s == "checked"), "switch is checked after confirmation");
}

/// ts: paired-device controls turn off without a confirmation
#[test]
fn paired_device_controls_turn_off_without_a_confirmation() {
    let mut stored = Object::new();
    stored.insert("remoteAppControlsEnabled", Value::Bool(true));
    let mut h = mount_app_controls(stored);
    h.click(REMOTE_SWITCH_KEY);
    assert!(
        h.state()
            .settings_saves
            .iter()
            .any(|p| p.get("remoteAppControlsEnabled").and_then(Value::as_bool) == Some(false)),
        "settings:set called with remoteAppControlsEnabled: false ({:?})",
        h.state().settings_saves
    );
    assert!(
        !states(&h, REMOTE_SWITCH_KEY).iter().any(|s| s == "checked"),
        "switch is unchecked immediately without confirmation"
    );
}

/// rust-only: a failed policy save keeps the previous state and names the setting and cause
#[test]
fn a_failed_policy_save_keeps_the_previous_state_and_names_the_setting_and_cause() {
    let mut h = mount_app_controls(Object::new());
    h.update(|s, _| s.fail_settings_save = true);
    h.click(POLICY_TRIGGER_KEY);
    let ask = h.by_role("option", "Ask every time").expect("Ask every time option");
    h.click(ask.key());
    h.settle();

    let alert = h.all_by_role("alert").into_iter().next().expect("the save banner");
    let says = text_under(&h, &alert);
    assert!(says.contains("Agent app actions policy"), "{says}");
    assert!(says.contains("disk full"), "{says}");
    // A security setting must not show the new value before the host confirms it.
    let trigger = h.by_role("combobox", "Agent app actions").expect("the policy");
    assert!(text_under(&h, &trigger).contains("Safe controls"));
}
