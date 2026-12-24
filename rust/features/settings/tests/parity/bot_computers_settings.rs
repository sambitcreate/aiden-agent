//! port-of: renderer/components/settings/bot-computers-settings.test.tsx

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BotComputerBuildStep, BotComputerGuestPermissions, BotComputerSetupState,
    BotComputerUnsupportedReason, BotComputersRequirements, BotComputersSettings, BotComputersSettingsPatch,
    BotComputersStatus,
};
use aiden_feature_settings::bot_computers::{
    ANNOUNCEMENT_KEY, BASE_SCREEN_KEY, BASE_SCREEN_RETRY_KEY, CANCEL_KEY, CHECK_PERMISSIONS_KEY, ELEMENT_CONTROL_KEY,
    MAX_RUNNING_SELECT_KEY, PROGRESS_KEY, REMOVE_CONFIRM_KEY, REMOVE_DIALOG_KEY, REMOVE_EVERYTHING_KEY,
    RUNNING_LIMIT_HINT_KEY, SET_UP_KEY, SKIP_PERMISSIONS_KEY, STATUS_RETRY_KEY, UPDATE_BASE_KEY,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsSection};

use crate::{has_text, mount_shell};

fn sample_status(setup: BotComputerSetupState) -> BotComputersStatus {
    BotComputersStatus {
        set_up_off: false,
        setup,
        settings: BotComputersSettings { max_running: 2, idle_stop_minutes: 30 },
        disk_used_bytes: 0,
        free_disk_bytes: Some(120 * 1024 * 1024 * 1024),
        computers: Vec::new(),
        requirements: BotComputersRequirements {
            download_bytes: 16 * 1000 * 1000 * 1000,
            base_disk_bytes: 40 * 1000 * 1000 * 1000,
            setup_free_bytes: 60 * 1000 * 1000 * 1000,
            memory_per_computer_bytes: 8 * 1024 * 1024 * 1024,
            base_version: "26.0".to_owned(),
        },
    }
}

fn mount_bc(supported: bool, status: Option<BotComputersStatus>) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = supported;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = status.map(Ok);
    let mut h = mount_shell(host);
    h.settle();
    h
}

/// ts: before Set up the page says what is downloaded, from where and how big, and downloads nothing
#[test]
fn before_set_up_says_what_is_downloaded_and_downloads_nothing() {
    let h = mount_bc(true, Some(sample_status(BotComputerSetupState::NotSetUp)));
    assert!(has_text(&h, "macOS 26.0"));
    assert!(has_text(&h, "Apple"));
    assert!(has_text(&h, "Nothing is downloaded until you choose Set up."));
    assert!(h.by_key(SET_UP_KEY).is_some());
    assert!(h.state().bot_computers_calls.is_empty());
}

/// ts: the download shows its percentage and Cancel, which takes focus from Set up and reaches main
#[test]
fn download_shows_percentage_and_cancel_takes_focus() {
    let mut h = mount_bc(true, Some(sample_status(BotComputerSetupState::NotSetUp)));
    h.click(SET_UP_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["set_up"]);
    h.update(|s, _| {
        if let Some(Ok(st)) = &mut s.bot_computers_status {
            st.setup =
                BotComputerSetupState::Downloading { received_bytes: 9_886_115_770, total_bytes: 19_772_231_540 };
        }
    });
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(CANCEL_KEY), "focus moves to the control that replaced Set up");
    // `aria-valuenow="50"`: the indicator covers half the bar.
    let bar = h.by_role("progressbar", "Downloading macOS").expect("progressbar");
    let indicator = h.by_key(&format!("{PROGRESS_KEY}-indicator")).expect("indicator");
    assert!((indicator.info.rect[2] - 0.5 * bar.info.rect[2]).abs() < 0.5);
    assert!(has_text(&h, "Downloading macOS 9.9 GB of 19.8 GB"));
    h.click(REMOVE_EVERYTHING_KEY);
    assert!(h.by_key(REMOVE_DIALOG_KEY).is_none(), "Cancel first");
    assert!(h.by_key(CANCEL_KEY).is_some());

    h.click(CANCEL_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["set_up", "cancel_set_up"]);
}

/// ts: a failed setup shows why and offers Try again
#[test]
fn failed_setup_shows_why_and_offers_try_again() {
    let h = mount_bc(
        true,
        Some(sample_status(BotComputerSetupState::Failed {
            message: "Not enough free disk space.".to_owned(),
            resumable: true,
        })),
    );
    assert!(has_text(&h, "Not enough free disk space."));
    assert!(has_text(&h, "Try again"));
    assert!(h.by_key(SET_UP_KEY).is_some());
}

/// ts: the running limit shows the memory cost and explains what happens at the limit in a hint
#[test]
fn running_limit_shows_memory_cost_and_hint() {
    let mut h = mount_bc(true, Some(sample_status(BotComputerSetupState::NotSetUp)));
    assert!(has_text(&h, "Each running computer uses about 8 GB of memory."));
    h.click(RUNNING_LIMIT_HINT_KEY);
    assert!(has_text(&h, "At the limit, the computer used longest ago stops"));
}

/// ts: changing a setting saves only that choice, and a refused save shows the old choice again
#[test]
fn changing_setting_saves_only_that_choice_and_refused_save_keeps_old() {
    let mut h = mount_bc(true, Some(sample_status(BotComputerSetupState::NotSetUp)));
    h.click(MAX_RUNNING_SELECT_KEY);
    h.click("bot-computers-max-running-menu-2");
    assert!(h.state().bot_computers_settings_patches.is_empty(), "two is the choice already made");
    assert!(h.by_key("bot-computers-max-running-menu").is_none(), "but it closes the list");
    h.click(MAX_RUNNING_SELECT_KEY);
    h.click("bot-computers-max-running-menu-1");
    assert_eq!(
        h.state().bot_computers_settings_patches,
        vec![BotComputersSettingsPatch { max_running: Some(1), idle_stop_minutes: None }]
    );
    assert!(has_text(&h, "1 computer"));

    h.update(|s, _| s.bot_computers_settings_error = Some("Refused by host".to_owned()));
    h.click(MAX_RUNNING_SELECT_KEY);
    h.settle();
    h.click("bot-computers-max-running-menu-2");
    h.settle();
    assert!(has_text(&h, "1 computer"));
    assert_eq!(h.state().bot_computers_settings_patches.len(), 2);
    assert!(h.state().errors().contains(&"Refused by host"));
}

/// ts: Remove everything asks first, then empties the page back to Set up
#[test]
fn remove_everything_asks_first_then_empties() {
    let mut status = sample_status(BotComputerSetupState::Ready {
        base_version: "26.0".to_owned(),
        base_build: "linux-v1".to_owned(),
        update_available: false,
        element_control: Some(true),
        element_control_note: None,
    });
    status.disk_used_bytes = 20 * 1000 * 1000 * 1000;
    let mut h = mount_bc(true, Some(status));
    h.click(REMOVE_EVERYTHING_KEY);
    assert!(h.by_key(REMOVE_DIALOG_KEY).is_some());
    assert!(h.state().bot_computers_calls.is_empty());

    h.click(REMOVE_CONFIRM_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["remove_everything"]);
    assert!(h.by_key(SET_UP_KEY).is_some());
}

/// ts: a newer pinned base offers Update base
#[test]
fn newer_pinned_base_offers_update_base() {
    let mut h = mount_bc(
        true,
        Some(sample_status(BotComputerSetupState::Ready {
            base_version: "26.0".to_owned(),
            base_build: "old-build".to_owned(),
            update_available: true,
            element_control: Some(true),
            element_control_note: None,
        })),
    );
    assert!(h.by_key(UPDATE_BASE_KEY).is_some());
    h.click(UPDATE_BASE_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["update_base"]);
}

/// ts: a Mac older than macOS 26 says why and offers nothing to set up
#[test]
fn mac_older_than_macos_26_says_why_and_offers_no_setup() {
    let h = mount_bc(
        true,
        Some(sample_status(BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::HostOs })),
    );
    assert!(has_text(&h, "Bot computers need macOS 26 or later on this Mac."));
    assert!(h.by_key(SET_UP_KEY).is_none());
    assert!(h.by_key(MAX_RUNNING_SELECT_KEY).is_none());
}

/// ts: without the Bot computers capability the page asks main for nothing
#[test]
fn without_capability_asks_host_for_nothing() {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bot_computers = false;
    host.bot_computers_status = Some(Ok(sample_status(BotComputerSetupState::NotSetUp)));
    fn page_only(s: &FakeSettingsHost, _cx: &mut rune::Cx<FakeSettingsHost>) -> rune::El {
        let look = <FakeSettingsHost as aiden_feature_settings::SettingsHost>::settings_look(s);
        aiden_feature_settings::bot_computers::page(s, &look)
    }
    let mut h = Harness::mount(host, page_only, (900.0, 1200.0), false);
    h.settle();
    assert_eq!(h.state().bot_computers_status_reads.get(), 0);
    assert!(has_text(&h, "Not available on this computer"));
}

/// ts: while setup waits for the grants, the page shows the base computer, what is allowed so far, Check again and Skip
#[test]
fn waiting_for_grants_shows_base_screen_permissions_check_and_skip() {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = true;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = Some(Ok(sample_status(BotComputerSetupState::BuildingBase {
        step: BotComputerBuildStep::Permissions,
        permissions: Some(BotComputerGuestPermissions { accessibility: true, screen_recording: false }),
    })));
    host.bot_computers_base_screen_grant =
        Some(Ok(("bot-computers".to_owned(), "aiden-bot-computers-base".to_owned())));
    let mut h = mount_shell(host);
    h.settle();

    assert!(h.by_role("region", "Base computer screen").is_some(), "live base screen region mounts");
    assert!(h.by_key(BASE_SCREEN_KEY).is_some());
    assert!(has_text(&h, "Accessibility"));
    assert!(has_text(&h, "Allowed"));
    assert!(has_text(&h, "Screen Recording"));
    assert!(has_text(&h, "Not yet"));
    assert!(h.by_key(CHECK_PERMISSIONS_KEY).is_some());
    assert!(h.by_key(SKIP_PERMISSIONS_KEY).is_some());

    h.click(CHECK_PERMISSIONS_KEY);
    h.click(SKIP_PERMISSIONS_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["check_permissions", "skip_permissions"]);

    // Once both are on and the probe passes, the step goes and the base is ready with element control.
    h.update(|s, _| {
        s.bot_computers_status = Some(Ok(sample_status(BotComputerSetupState::Ready {
            base_version: "26.0".to_owned(),
            base_build: "linux-v1".to_owned(),
            update_available: false,
            element_control: Some(true),
            element_control_note: None,
        })));
    });
    h.settle();
    assert!(h.by_key(CHECK_PERMISSIONS_KEY).is_none());
    let element_control = h.by_role("group", "Element control").expect("Element control row");
    assert!(crate::text_under(&h, &element_control).contains("On"));
}

/// ts: a base the lent screen can't reach says so and offers Try again
#[test]
fn unreachable_base_screen_says_so_and_offers_try_again() {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = true;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = Some(Ok(sample_status(BotComputerSetupState::BuildingBase {
        step: BotComputerBuildStep::Permissions,
        permissions: Some(BotComputerGuestPermissions { accessibility: false, screen_recording: false }),
    })));
    host.bot_computers_base_screen_grant = Some(Err("The base computer isn't waiting for you.".to_owned()));
    let mut h = mount_shell(host);
    h.settle();

    let alert = h.by_role("alert", "").or_else(|| h.by_key(BASE_SCREEN_KEY)).expect("base screen alert");
    assert!(crate::text_under(&h, &alert).contains("The base computer isn't waiting for you."));
    assert!(h.by_key(BASE_SCREEN_RETRY_KEY).is_some());
    h.click(BASE_SCREEN_RETRY_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["retry_base_screen"]);
}

/// A screen that connects after a failed Try again replaces the old error.
#[test]
fn connected_base_screen_wins_over_an_earlier_retry_failure() {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = true;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = Some(Ok(sample_status(BotComputerSetupState::BuildingBase {
        step: BotComputerBuildStep::Permissions,
        permissions: None,
    })));
    host.bot_computers_base_screen_grant = Some(Err("not yet".to_owned()));
    host.bot_computers_base_screen_retry_error = Some("still starting".to_owned());
    let mut h = mount_shell(host);
    h.settle();
    h.click(BASE_SCREEN_RETRY_KEY);
    h.settle();
    h.update(|s, _| {
        s.bot_computers_base_screen_grant = Some(Ok(("bot-computers".to_owned(), "base".to_owned())));
    });
    h.settle();
    assert!(h.by_role("region", "Base computer screen").is_some());
    assert!(h.by_key(BASE_SCREEN_RETRY_KEY).is_none());
}

/// Setup's progress is announced without repeating every percentage.
#[test]
fn setup_announces_the_download_without_its_percentage() {
    let h = mount_bc(
        true,
        Some(sample_status(BotComputerSetupState::Downloading { received_bytes: 4_000, total_bytes: 16_000 })),
    );
    let said = h.by_key(ANNOUNCEMENT_KEY).expect("announcement");
    assert_eq!(said.name(), Some("Downloading macOS"));
}

#[test]
fn failed_status_read_offers_try_again() {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = true;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = Some(Err("Could not inspect local VMs.".to_owned()));
    let mut h = mount_shell(host);
    h.settle();

    assert!(has_text(&h, "Could not inspect local VMs."));
    assert!(h.by_key(STATUS_RETRY_KEY).is_some());
    h.click(STATUS_RETRY_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["retry_status"]);
}

/// ts: a ready base without element control says why and offers to set it up
#[test]
fn ready_base_without_element_control_says_why_and_offers_setup() {
    let mut h = mount_bc(
        true,
        Some(sample_status(BotComputerSetupState::Ready {
            base_version: "26.0".to_owned(),
            base_build: "linux-v1".to_owned(),
            update_available: false,
            element_control: Some(false),
            element_control_note: Some("Accessibility was skipped during setup.".to_owned()),
        })),
    );
    assert!(has_text(&h, "Accessibility was skipped during setup."));
    assert!(h.by_key(ELEMENT_CONTROL_KEY).is_some());
    h.click(ELEMENT_CONTROL_KEY);
    assert_eq!(h.state().bot_computers_calls, vec!["set_up_element_control"]);
}

/// rust-only: with Set up off the page says why and offers no Set up, but leftovers can be removed
#[test]
fn set_up_off_says_why_and_still_removes_leftovers() {
    let off = || BotComputersStatus {
        set_up_off: true,
        ..sample_status(BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff })
    };
    let h = mount_bc(true, Some(off()));
    assert!(has_text(&h, BOT_COMPUTER_SET_UP_OFF));
    for key in [SET_UP_KEY, UPDATE_BASE_KEY, MAX_RUNNING_SELECT_KEY, REMOVE_EVERYTHING_KEY] {
        assert!(h.by_key(key).is_none(), "{key}");
    }

    let mut h = mount_bc(true, Some(BotComputersStatus { disk_used_bytes: 9_000_000_000, ..off() }));
    assert!(h.by_key(SET_UP_KEY).is_none());
    assert!(h.by_key(MAX_RUNNING_SELECT_KEY).is_none());
    h.click(REMOVE_EVERYTHING_KEY);
    assert!(has_text(&h, "This version of Aiden can't set Bot computers up again."));
    assert!(!has_text(&h, "choose Set up and download macOS again"));
}
