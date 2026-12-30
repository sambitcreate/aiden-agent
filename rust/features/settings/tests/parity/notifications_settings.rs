//! port-of: renderer/components/settings/notifications-settings.test.tsx
//!
//! Port of main's `renderer/components/settings/notifications-settings.test.tsx` (#1197,
//! 949c8031c2), which this branch's TypeScript does not have yet.

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::notifications::{self, BOTS_KEY, PREVIEWS_KEY, SCHEDULED_KEY};
use aiden_json::{Object, json};
use aiden_rune_test::Harness;
use aiden_settings_core::{AppSettings, SettingsSection};
use rune::{Cx, El, col};

use crate::{has_text, states};

const ON: &str = "Drafted the Q3 summary — ready for your review.";
const OFF: &str = "Needs your input";

fn mount(saved: Option<Object>, fails: bool) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Notifications);
    host.settings = saved.as_ref().map(AppSettings::from_object);
    host.stored = saved;
    host.fail_settings_save = fails;
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(notifications::page(s, &look))
    }
    Harness::mount(host, view, (900.0, 700.0), false)
}

fn checked(h: &Harness<FakeSettingsHost>) -> bool {
    states(h, PREVIEWS_KEY).iter().any(|s| s == "checked")
}

/// ts: Message previews defaults to on, saves false on toggle, and updates live banner preview
#[test]
fn message_previews_start_on_and_the_picture_follows_the_saved_choice() {
    let mut h = mount(Some(Object::new()), false);
    assert!(h.by_role("switch", "Message previews").is_some());
    assert!(h.by_role("region", "Desktop notification banner preview").is_some());
    assert!(checked(&h) && has_text(&h, ON));
    assert!(has_text(&h, "How banners appear right now with previews turned on."));

    assert!(h.click(PREVIEWS_KEY));
    assert_eq!(h.state().settings_saves, vec![json!({ "notificationPreviews": false })]);
    assert!(!checked(&h) && has_text(&h, OFF) && !has_text(&h, ON));
    assert!(has_text(&h, "How banners appear right now with previews turned off."));

    let loading = mount(None, false);
    assert!(states(&loading, PREVIEWS_KEY).iter().any(|s| s == "disabled"), "nothing to change before it is read");
}

/// ts: renders saved notificationPreviews: false and shows inline SettingsSaveBanner on save failure
#[test]
fn a_choice_that_cannot_be_saved_changes_nothing_and_says_so() {
    let mut off = Object::new();
    off.insert("notificationPreviews", false.into());
    let h = mount(Some(off), false);
    assert!(!checked(&h) && has_text(&h, OFF));

    let mut h = mount(Some(Object::new()), true);
    assert!(h.click(PREVIEWS_KEY));
    assert_eq!(h.state().settings_save_attempts, vec![json!({ "notificationPreviews": false })]);
    assert!(checked(&h) && has_text(&h, ON), "the switch and the picture stay as saved");
    assert!(has_text(&h, "Couldn't save the notification previews setting."));
}

/// ts: Where schedules live rows navigate to Scheduled tasks and Bots
#[test]
fn the_two_rows_open_scheduled_tasks_and_bots() {
    for (key, section) in [(SCHEDULED_KEY, SettingsSection::ScheduledTasks), (BOTS_KEY, SettingsSection::Bots)] {
        let mut h = mount(Some(Object::new()), false);
        assert!(h.click(key));
        assert_eq!(h.state().settings_ui().section, section);
    }
}

/// Pictures of the page for a person to look at (`AIDEN_SNAP_DIR`).
#[test]
fn snap_the_notifications_page() {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let Some(dir) = env.get("AIDEN_SNAP_DIR").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).expect("a folder for the pictures");
    for (dark, saved) in [(false, true), (true, true), (false, false)] {
        let settings = aiden_json::json!({ "notificationPreviews": saved });
        let mut host = FakeSettingsHost::new(SettingsSection::Notifications).with_settings(&settings);
        host.dark = dark;
        host.capabilities.ported = aiden_settings_core::SectionSet::ALL;
        let mut h = Harness::mount(
            host,
            |s: &FakeSettingsHost, cx: &mut Cx<FakeSettingsHost>| aiden_feature_settings::view(s, cx),
            (1100.0, 800.0),
            dark,
        );
        h.settle();
        h.snap_to(dir.join(format!("notifications-{}-{saved}.png", if dark { "dark" } else { "light" })));
    }
}
