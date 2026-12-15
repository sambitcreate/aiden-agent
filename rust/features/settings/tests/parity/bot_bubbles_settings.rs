//! port-of: renderer/components/settings/bot-bubbles-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::bot_bubbles::{self, ALLOW_KEY, FLOAT_KEY};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_json::{Object, json};
use aiden_rune_test::Harness;
use aiden_settings_core::{AppSettings, SettingsSection};
use rune::{Cx, El, col};

use crate::{has_text, states};

fn mount(saved: Object, float_over_apps_available: bool) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::BotBubbles);
    host.settings = Some(AppSettings::from_object(&saved));
    host.stored = Some(saved);
    host.bot_bubbles_float_over_apps_available = float_over_apps_available;
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(bot_bubbles::page(s, &look))
    }
    Harness::mount(host, view, (900.0, 600.0), false)
}

/// ts: both switches start on, and each saves its own setting
#[test]
fn both_switches_start_on_and_each_saves_its_own_setting() {
    let mut h = mount(Object::new(), true);
    let allow = h.by_role("switch", "Allow bubbles").expect("Allow bubbles switch");
    let float = h.by_role("switch", "Float over other apps").expect("Float over other apps switch");
    assert!(!states(&h, ALLOW_KEY).iter().any(|s| s == "disabled"));
    assert!(states(&h, ALLOW_KEY).iter().any(|s| s == "checked"));
    assert!(states(&h, FLOAT_KEY).iter().any(|s| s == "checked"));

    assert!(h.click(float.key()));
    assert_eq!(h.state().settings_saves, vec![json!({ "botBubblesFloatOverApps": false })]);
    assert!(!states(&h, FLOAT_KEY).iter().any(|s| s == "checked"));

    assert!(h.click(allow.key()));
    assert_eq!(h.state().settings_saves.get(1), Some(&json!({ "botBubblesEnabled": false })));
    assert!(!states(&h, ALLOW_KEY).iter().any(|s| s == "checked"));
}

/// ts: with bubbles off, Float over other apps can't be changed
#[test]
fn with_bubbles_off_float_over_apps_cant_be_changed() {
    let mut saved = Object::new();
    saved.insert("botBubblesEnabled", false.into());
    let h = mount(saved, true);
    let _float = h.by_role("switch", "Float over other apps").expect("Float over other apps switch");
    let _allow = h.by_role("switch", "Allow bubbles").expect("Allow bubbles switch");
    assert!(!states(&h, ALLOW_KEY).iter().any(|s| s == "checked"));
    assert!(states(&h, FLOAT_KEY).iter().any(|s| s == "disabled"));
}

/// ts: where heads can't float over other apps, the switch is replaced by a note
#[test]
fn where_heads_cant_float_over_apps_the_switch_is_replaced_by_a_note() {
    let h = mount(Object::new(), false);
    assert!(h.by_role("switch", "Allow bubbles").is_some());
    assert!(h.by_role("switch", "Float over other apps").is_none());
    assert!(has_text(&h, "On this desktop, heads stay inside the Aiden window."));
}
