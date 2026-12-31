//! Settings changes that do not save (`useSettingsSave` + `SettingsSaveBanner`): each page says so
//! in place and saves the same change again on Retry.
//!
//! port-of: renderer/components/settings/local-voice-settings.test.tsx

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aiden_e2e::{AppHarness, Options, read_optional_json};
use aiden_json::{Value, json};
use aiden_settings_core::SettingsSection;

use super::{click_revealed, reveal};
use crate::open_settings_section;

/// The profile folder takes no writes until this drops, so settings.json cannot be saved.
struct FullDisk(PathBuf);

impl FullDisk {
    fn at(folder: &Path) -> Self {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).expect("folder made read-only");
        Self(folder.to_owned())
    }
}

impl Drop for FullDisk {
    fn drop(&mut self) {
        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755)).ok();
    }
}

/// A locked `settings.json` (Finder's Locked box) until this drops. It holds through the writes of
/// other stores, which make the profile folder writable again.
#[cfg(target_os = "macos")]
struct LockedFile(PathBuf);

#[cfg(target_os = "macos")]
impl LockedFile {
    fn settings(app: &AppHarness) -> Self {
        let file = Self(app.paths().user_data.join("settings.json"));
        file.flag("uchg");
        file
    }

    fn flag(&self, flag: &str) {
        let status = std::process::Command::new("/usr/bin/chflags").arg(flag).arg(&self.0).status();
        assert!(status.is_ok_and(|status| status.success()), "chflags {flag} {}", self.0.display());
    }
}

#[cfg(target_os = "macos")]
impl Drop for LockedFile {
    fn drop(&mut self) {
        self.flag("nouchg");
    }
}

/// Runs `act` while the profile takes no writes.
pub(super) fn on_a_full_disk(app: &mut AppHarness, act: impl FnOnce(&mut AppHarness)) {
    let disk = FullDisk::at(&app.paths().user_data);
    act(app);
    app.pump();
    drop(disk);
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// `settings.<key>` as saved.
fn saved(app: &AppHarness, key: &str) -> Option<Value> {
    read_optional_json(&app.paths().user_data.join("settings.json"))?.get("settings")?.get(key).cloned()
}

fn checked(app: &AppHarness, key: &str) -> bool {
    let name = app.h.by_key(key).and_then(|n| n.name().map(str::to_owned)).expect("a named switch");
    app.has_state("switch", &name, "checked")
}

/// Clicks `switch` while nothing can be saved, expects `banner_key` to say `failure`, then has Retry
/// save it.
fn fails_then_retries(app: &mut AppHarness, switch: &str, banner_key: &str, failure: &str, key: &str, value: &Value) {
    let before = checked(app, switch);
    let disk = FullDisk::at(&app.paths().user_data);
    click_revealed(app, switch);
    app.pump();
    drop(disk);
    assert!(app.h.by_key(banner_key).is_some(), "{key}: no banner");
    assert!(app.has_text_containing(failure), "{key}: {failure}");
    assert_ne!(saved(app, key).as_ref(), Some(value), "{key} was not saved");
    assert_eq!(checked(app, switch), before, "{key}: the switch shows what is saved");

    click_revealed(app, &format!("{banner_key}-retry"));
    app.pump();
    assert_eq!(saved(app, key).as_ref(), Some(value), "{key} after Retry");
    assert_ne!(checked(app, switch), before, "{key}: the switch follows");
    assert!(app.h.by_key(banner_key).is_none(), "{key}: the banner goes once it saved");
}

#[test]
fn a_voice_change_that_does_not_save_waits_in_the_engine_banner_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Voice);
    click_revealed(&mut app, "local-voice-performance-fold");
    app.h.settle();
    fails_then_retries(
        &mut app,
        "switch-trim-silence",
        "settings-save-banner-local-voice",
        "Aiden couldn’t change silence trimming.",
        "voiceTrimSilence",
        &json!(false),
    );
}

#[test]
fn a_message_previews_change_that_does_not_save_waits_in_the_page_banner_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Notifications);
    fails_then_retries(
        &mut app,
        "notifications-previews",
        "settings-save-banner-notifications",
        "Couldn't save the notification previews setting.",
        "notificationPreviews",
        &json!(false),
    );
}

#[test]
fn a_live_change_that_does_not_save_waits_in_the_page_banner_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    fails_then_retries(
        &mut app,
        "live-chat-access-switch",
        "settings-save-banner-aiden-live",
        "Couldn’t change whether Live can use the open chat.",
        "aidenLiveChatAccess",
        &json!(false),
    );
}

#[test]
fn a_scheduled_tasks_change_that_does_not_save_waits_in_the_page_banner_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::ScheduledTasks);
    fails_then_retries(
        &mut app,
        "sched-keep-awake-bot-routines",
        "scheduled-settings-save-banner",
        "Couldn’t update scheduled task settings.",
        "keepAwakeForBotRoutines",
        &json!(true),
    );
}

#[test]
fn a_chat_title_provider_that_does_not_save_waits_over_custom_endpoints_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Providers);
    click_revealed(&mut app, aiden_feature_providers::page::ADVANCED_KEY);
    app.wait_until("the title provider row", |a| a.role("combobox", "Chat title provider").is_some());
    click_revealed(&mut app, "providers-chat-title-select");
    app.h.settle();
    let disk = FullDisk::at(&app.paths().user_data);
    click_revealed(&mut app, "providers-chat-title-opt-chat-model");
    app.pump();
    drop(disk);
    assert!(app.has_text_containing("Couldn't save the chat title provider."));
    let banner = app.h.by_key("settings-save-banner-chat-title-provider").expect("the banner");
    let row = app.h.by_key("providers-custom-endpoints").expect("Custom endpoints");
    assert!(banner.info.rect[1] < row.info.rect[1], "the banner is over Custom endpoints");
    click_revealed(&mut app, "settings-save-banner-chat-title-provider-retry");
    app.pump();
    assert_eq!(saved(&app, "chatTitleProviderId"), Some(json!("chat-model")));
    assert!(!app.has_text_containing("Couldn't save the chat title provider."));
}

/// ts: a failed missing-model cleanup reports once and Retry clears it without looping
/// A chosen speech model that is gone is given up once; when that does not save, the page says so
/// instead of trying over and over.
#[test]
fn giving_up_a_missing_speech_model_is_reported_once_and_retried_from_the_banner() {
    let mut app = launched();
    // Opening Settings makes the profile folder writable again, so only the tab change happens
    // on the full disk.
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    app.with_app(|s| s.services.settings.set(&json!({ "localVoiceModel": "parakeet-v3" })).map(|_| ())).expect("saved");
    let disk = FullDisk::at(&app.paths().user_data);
    open_settings_section(&mut app, SettingsSection::Voice);
    app.pump();
    drop(disk);
    let failure = "Aiden couldn’t clear the missing speech model selection.";
    assert!(app.has_text_containing(failure));
    app.pump();
    assert_eq!(saved(&app, "localVoiceModel"), Some(json!("parakeet-v3")), "it waits for Retry");
    reveal(&mut app, "settings-save-banner-local-voice-retry");
    app.click_key("settings-save-banner-local-voice-retry");
    app.pump();
    assert_ne!(saved(&app, "localVoiceModel"), Some(json!("parakeet-v3")));
    assert!(!app.has_text_containing(failure));
}

/// Leaving the page forgets what did not save there; `leaving` covers the other ways out.
#[test]
fn leaving_the_page_drops_a_change_that_did_not_save() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    let disk = FullDisk::at(&app.paths().user_data);
    click_revealed(&mut app, "live-chat-access-switch");
    app.pump();
    drop(disk);
    assert!(app.h.by_key("settings-save-banner-aiden-live").is_some());
    open_settings_section(&mut app, SettingsSection::Voice);
    open_settings_section(&mut app, SettingsSection::GeminiLive);
    assert!(app.h.by_key("settings-save-banner-aiden-live").is_none());
    assert_ne!(saved(&app, "aidenLiveChatAccess"), Some(json!(false)), "the switch was never saved off");
    assert!(checked(&app, "live-chat-access-switch"), "so it still shows on");
}

/// Clicks `switch` while nothing can be saved, expects
/// `banner` to say `failure` with the switch as it was, then has Retry change it.
#[cfg(target_os = "macos")]
fn waits_for_retry(app: &mut AppHarness, switch: &str, banner: &str, failure: &str) {
    let before = checked(app, switch);
    let locked = LockedFile::settings(app);
    on_a_full_disk(app, |app| click_revealed(app, switch));
    drop(locked);
    app.wait_until(failure, |a| a.has_text_containing(failure));
    assert_eq!(checked(app, switch), before, "{switch} shows what is saved");
    assert!(app.state().live_toasts().is_empty(), "{switch}: the banner is the only report");

    click_revealed(app, &format!("{banner}-retry"));
    app.wait_until("the banner goes once it saved", |a| !a.has_text_containing(failure));
    assert_ne!(checked(app, switch), before, "{switch} follows");
}

#[cfg(target_os = "macos")]
#[test]
fn hooks_web_search_read_aloud_and_the_watchdog_each_wait_in_their_pages_banner_for_retry() {
    let mut app = launched();
    for (section, switch, scope, failure) in [
        (SettingsSection::Hooks, "hooks-pause-all", "hooks", "Couldn’t change Pause all hooks."),
        (
            SettingsSection::Websearch,
            aiden_feature_settings::web_search::view::MASTER_SWITCH_KEY,
            "web-search",
            "Couldn’t save Web Search settings.",
        ),
        (SettingsSection::Tts, "tts-enabled-switch", "tts", "Could not save Text to Speech settings."),
        (
            SettingsSection::SubagentWatchdog,
            "watchdog-enable-switch",
            "subagent-watchdog",
            "Could not save second-model watchdog.",
        ),
    ] {
        open_settings_section(&mut app, section);
        app.wait_until(switch, |a| a.h.by_key(switch).is_some());
        waits_for_retry(&mut app, switch, &format!("settings-save-banner-{scope}"), failure);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_chat_bubbles_change_that_does_not_save_waits_in_the_appearance_banner_for_retry() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Experiments);
    let style = |app: &AppHarness| saved(app, "appearance").and_then(|a| a.get("chatViewStyle").cloned());
    let locked = LockedFile::settings(&app);
    click_revealed(&mut app, "appearance-chat-bubbles");
    app.advance_clock(aiden_feature_settings::appearance::SAVE_DEBOUNCE_MS as u64);
    app.wait_until("the banner", |a| a.has_text_containing("Appearance changes are not saved"));
    drop(locked);
    assert_ne!(style(&app), Some(json!("cards")));
    click_revealed(&mut app, "appearance-status-retry");
    app.wait_until("the banner to go", |a| !a.has_text_containing("Appearance changes are not saved"));
    assert_eq!(style(&app), Some(json!("cards")));
}

#[test]
fn a_link_choice_that_does_not_save_waits_in_the_appearance_banner_for_retry() {
    use aiden_browser::link_routing::BrowserLinkOpening;

    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Links);
    let chosen = |app: &AppHarness| app.state().services.browser.defaults().link_opening;
    let before = chosen(&app);
    assert_ne!(before, BrowserLinkOpening::External);
    let folder = app.paths().user_data.join("browser");
    std::fs::create_dir_all(&folder).expect("the browser's folder");
    let disk = FullDisk::at(&folder);
    click_revealed(&mut app, aiden_feature_settings::appearance::BROWSER_LINK_OPENING_KEY);
    app.h.settle();
    app.click_role("option", "System browser");
    app.pump();
    drop(disk);
    assert!(app.has_text_containing("Could not save Open chat links in."));
    assert_eq!(chosen(&app), before, "the last choice stays");
    click_revealed(&mut app, "appearance-status-retry");
    app.pump();
    assert!(!app.has_text_containing("Could not save Open chat links in."));
    assert_eq!(chosen(&app), BrowserLinkOpening::External);
    assert!(std::fs::read_to_string(folder.join("state.json")).expect("saved").contains("external"));
}
