//! port-of: renderer/components/settings/bot-computers-settings.test.tsx

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BotComputerController, BotComputerDefaultMode, BotComputerKind, BotComputerRunState,
    BotComputerSetupState, BotComputerStatus, BotComputerUnsupportedReason, BotComputerVmStatus,
    BotComputersMigrationNotice, BotComputersRequirements, BotComputersSettings, BotComputersSettingsPatch,
    BotComputersStatus,
};
use aiden_feature_settings::bot_computers::{
    ANNOUNCEMENT_KEY, BotComputersChange, CANCEL_KEY, CREATE_DIALOG_KEY, CREATE_NAME_KEY, DELETE_DIALOG_KEY,
    DISMISS_NOTICE_KEY, NEW_COMPUTER_KEY, PROGRESS_KEY, REMOVE_CONFIRM_KEY, REMOVE_EVERYTHING_KEY, RENAME_DIALOG_KEY,
    RENAME_NAME_KEY, RESET_DIALOG_KEY, RUNNING_KEY, RUNNING_LIMIT_HINT_KEY, SET_UP_KEY, STATUS_RETRY_KEY,
    UPDATE_BASE_KEY, change_finished, delete_key, rename_key, reset_key,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsSection};

use crate::{has_text, is_disabled};

const BUILD: &str = "20261123-2671";

fn status(setup: BotComputerSetupState) -> BotComputersStatus {
    BotComputersStatus {
        setup,
        settings: BotComputersSettings::default(),
        disk_used_bytes: 0,
        free_disk_bytes: None,
        vms: Vec::new(),
        computers: Vec::new(),
        requirements: BotComputersRequirements {
            download_bytes: 3_221_225_472,
            base_disk_bytes: 8_000_000_000,
            setup_free_bytes: 24_696_061_952,
            memory_per_computer_bytes: 4 * 1024 * 1024 * 1024,
            base_version: "13".to_owned(),
            max_running_limit: 4,
        },
        migration_notice: None,
    }
}

fn ready(update_available: bool) -> BotComputerSetupState {
    BotComputerSetupState::Ready {
        base_version: "13".to_owned(),
        base_build: BUILD.to_owned(),
        update_available,
        element_control: None,
    }
}

fn vm(id: &str, name: &str, state: BotComputerRunState) -> BotComputerVmStatus {
    BotComputerVmStatus {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: BotComputerKind::Dedicated,
        vm_name: format!("aiden-vm-{id}"),
        state,
        base_build: BUILD.to_owned(),
        outdated: false,
        assigned_bot_ids: Vec::new(),
        active_bot_id: None,
        queued_bot_ids: Vec::new(),
        disk_used_bytes: None,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
    }
}

fn host(status: BotComputersStatus) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(SettingsSection::BotComputers);
    host.capabilities.bots = Some(true);
    host.capabilities.bot_computers = true;
    host.capabilities.ported = SectionSet::ALL;
    host.bot_computers_status = Some(Ok(status));
    host.bot_computers_bot_names =
        [("bot-1", "Ada"), ("bot-2", "Ben")].map(|(id, name)| (id.to_owned(), name.to_owned())).into();
    host
}

/// Tall enough to show the whole page: a click lands on what is on screen, and nothing here scrolls.
fn mount(status: BotComputersStatus) -> Harness<FakeSettingsHost> {
    let mut h = Harness::mount(host(status), |s, cx| aiden_feature_settings::view(s, cx), (1280.0, 1600.0), false);
    h.settle();
    h
}

fn set_status(h: &mut Harness<FakeSettingsHost>, next: BotComputersStatus) {
    h.update(|s, _| s.bot_computers_status = Some(Ok(next)));
    h.settle();
}

/// The host's answer to the page's running change, after the status that shows its result.
fn finish(h: &mut Harness<FakeSettingsHost>, result: Result<(), &str>) {
    h.update(|s, tx| change_finished(s, result.map_err(str::to_owned), tx));
    h.settle();
}

fn vms(h: &mut Harness<FakeSettingsHost>, change: impl FnOnce(&mut Vec<BotComputerVmStatus>)) {
    h.update(|s, _| {
        if let Some(Ok(status)) = &mut s.bot_computers_status {
            change(&mut status.vms);
        }
    });
}

/// Opens the Running card, which is closed at first (bot-computers-settings.tsx:747).
fn open_running(h: &mut Harness<FakeSettingsHost>) {
    assert!(h.by_role("combobox", "Computers running at once").is_none(), "Running is closed at first");
    assert!(h.click(RUNNING_KEY));
    h.settle();
}

fn options(h: &mut Harness<FakeSettingsHost>, select: &str) -> Vec<String> {
    let trigger = h.by_role("combobox", select).unwrap_or_else(|| panic!("no {select} select"));
    assert!(h.click(trigger.key()));
    h.settle();
    h.all_by_role("menuitemradio").iter().filter_map(|node| node.name().map(str::to_owned)).collect()
}

fn choose(h: &mut Harness<FakeSettingsHost>, select: &str, option: &str) {
    options(h, select);
    let row = h.by_role("menuitemradio", option).unwrap_or_else(|| panic!("no {option} option"));
    assert!(h.click(row.key()));
    h.settle();
}

fn confirm_key(dialog: &str) -> String {
    format!("{dialog}-confirm")
}

/// main: before Set up the page says what Debian image is downloaded and how big, and downloads nothing
#[test]
fn before_set_up_says_what_debian_image_is_downloaded_and_downloads_nothing() {
    let mut h = mount(status(BotComputerSetupState::NotSetUp));
    assert!(has_text(&h, "downloads Debian 13 (about 3 GB, plus desktop packages)"));
    assert!(has_text(&h, "base computer of about 8 GB"));
    assert!(has_text(&h, "needs about 25 GB free"));
    assert!(has_text(&h, "Nothing is downloaded until you choose Set up."));
    assert!(has_text(&h, "about 4 GB of memory"));
    assert!(!has_text(&h, "Apple"));
    assert!(!has_text(&h, "macOS 26"));
    assert!(h.state().bot_computers_calls.is_empty(), "opening the page only reads status");
    assert!(h.state().bot_computers_changes.is_empty());
    h.click(SET_UP_KEY);
    assert_eq!(h.state().bot_computers_calls, ["set_up"]);
}

/// ts: the download shows its percentage and Cancel, which takes focus from Set up and reaches main
#[test]
fn download_shows_percentage_and_cancel_takes_focus() {
    let mut h = mount(status(BotComputerSetupState::NotSetUp));
    h.click(SET_UP_KEY);
    set_status(
        &mut h,
        status(BotComputerSetupState::Downloading { received_bytes: 1_610_612_736, total_bytes: 3_221_225_472 }),
    );
    assert_eq!(h.focused().as_deref(), Some(CANCEL_KEY), "focus moves to the control that replaced Set up");
    let bar = h.by_role("progressbar", "Downloading Debian Linux").expect("progressbar");
    let indicator = h.by_key(&format!("{PROGRESS_KEY}-indicator")).expect("indicator");
    assert!((indicator.info.rect[2] - 0.5 * bar.info.rect[2]).abs() < 0.5, "half done");
    assert!(has_text(&h, "Downloading Debian Linux 1.6 GB of 3.2 GB"));
    let announced = h.by_key(ANNOUNCEMENT_KEY).expect("announcement");
    assert_eq!(announced.name(), Some("Downloading Debian Linux"), "without the changing numbers");
    assert!(is_disabled(&h, REMOVE_EVERYTHING_KEY), "Cancel first");
    h.click(CANCEL_KEY);
    assert_eq!(h.state().bot_computers_calls, ["set_up", "cancel_set_up"]);
    assert!(h.by_key(SET_UP_KEY).is_some());
}

/// ts: a failed setup shows why and offers Try again
#[test]
fn a_failed_setup_shows_why_and_offers_try_again() {
    let h = mount(status(BotComputerSetupState::Failed {
        message: "The download stalled. Choose Set up to continue where it stopped.".to_owned(),
        resumable: true,
    }));
    assert!(has_text(&h, "The download stalled"));
    assert!(h.by_role("button", "Try again").is_some());
}

/// main: the running limit shows the memory cost, offers up to maxRunningLimit, and explains what happens at the limit
#[test]
fn the_running_limit_shows_the_memory_cost_and_explains_the_limit() {
    let mut h = mount(status(ready(false)));
    open_running(&mut h);
    assert!(has_text(&h, "Each running computer uses about 4 GB of memory."));
    h.click(RUNNING_LIMIT_HINT_KEY);
    h.settle();
    assert!(has_text(&h, "used longest ago stops"));
}

/// main: changing a setting saves up to 4 computers, and a refused save restores the old choice
#[test]
fn changing_a_setting_saves_only_it_and_a_refused_save_keeps_the_old_choice() {
    let mut h = mount(status(ready(false)));
    let says = |h: &Harness<FakeSettingsHost>, summary: &str| {
        assert!(h.by_role("button", &format!("Running {summary}")).is_some(), "Running says {summary}");
    };
    says(&h, "Shared computer · 2 computers · Stop after 10 minutes");
    open_running(&mut h);
    assert_eq!(
        options(&mut h, "Computers running at once"),
        ["1 computer", "2 computers", "3 computers", "4 computers"]
    );
    h.press("Escape");
    h.settle();
    choose(&mut h, "Computers running at once", "4 computers");
    assert_eq!(
        h.state().bot_computers_settings_patches,
        [BotComputersSettingsPatch { max_running: Some(4), ..Default::default() }]
    );
    says(&h, "Shared computer · 4 computers · Stop after 10 minutes");

    h.update(|s, _| s.bot_computers_settings_error = Some("The disk is full.".to_owned()));
    choose(&mut h, "Stop when idle", "30 minutes");
    says(&h, "Shared computer · 4 computers · Stop after 10 minutes");
    assert!(h.state().errors().contains(&"The disk is full."));
}

/// Rust-only: a settings search for a row inside Running opens the card (its rows are listed under
/// it since main's bot-computers-settings.tsx:747).
#[test]
fn a_search_result_inside_running_opens_the_card() {
    let mut h = mount(status(ready(false)));
    let row = "bot-computers-idle-stop-field";
    assert!(h.by_key(row).is_none());
    h.update(|s, tx| {
        let entry = aiden_feature_settings::search::search_index(s).get(row).expect("the row is listed").clone();
        aiden_feature_settings::reveal::reveal_row(s, &entry, tx);
    });
    h.settle();
    assert!(h.by_key(row).is_some());
}

/// main: running-at-once choices are capped by maxRunningLimit from host memory
#[test]
fn running_choices_are_capped_by_the_hosts_limit() {
    let mut small = status(ready(false));
    small.requirements.max_running_limit = 1;
    let mut h = mount(small);
    open_running(&mut h);
    // Two were allowed on a bigger Mac; this one runs one.
    assert_eq!(options(&mut h, "Computers running at once"), ["1 computer"]);
    assert!(!has_text(&h, "2 computers"));
}

/// main: Remove everything asks first with Linux copy, then empties the page back to Set up
#[test]
fn remove_everything_asks_first_then_empties_the_page() {
    let mut full = status(ready(false));
    full.disk_used_bytes = 9_000_000_000;
    full.free_disk_bytes = Some(400_000_000_000);
    full.computers = vec![BotComputerStatus {
        bot_id: "bot-1".to_owned(),
        vm_name: "aiden-bot-0123456789abcdef".to_owned(),
        computer_id: "aiden-bot-0123456789abcdef".to_owned(),
        computer_name: "Dedicated computer".to_owned(),
        shared: false,
        state: BotComputerRunState::Stopped,
        base_build: BUILD.to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }];
    let mut h = mount(full);
    assert!(has_text(&h, "9 GB · 400 GB free"));
    assert!(has_text(&h, "The base computer and 1 Bot computer."));
    h.click(REMOVE_EVERYTHING_KEY);
    h.settle();
    assert!(h.by_role("alertdialog", "Remove every Bot computer?").is_some());
    assert!(has_text(&h, "Set up redownloads"));
    assert!(has_text(&h, "Bot Computer folders stay"));
    assert!(h.state().bot_computers_changes.is_empty(), "nothing is removed before confirming");
    h.click(REMOVE_CONFIRM_KEY);
    h.settle();
    assert_eq!(h.state().bot_computers_changes, [BotComputersChange::RemoveEverything]);
    assert!(is_disabled(&h, REMOVE_EVERYTHING_KEY), "it can't be asked for twice while it runs");
    set_status(&mut h, status(BotComputerSetupState::NotSetUp));
    finish(&mut h, Ok(()));
    assert!(h.by_role("button", "Set up").is_some());
    assert_eq!(h.focused().as_deref(), Some(SET_UP_KEY), "the button that opened the dialog is off now");
}

/// main: a newer pinned base offers Update base and omits macOS element-control controls
#[test]
fn a_newer_pinned_base_offers_update_base() {
    let mut h = mount(status(ready(true)));
    h.click(UPDATE_BASE_KEY);
    assert_eq!(h.state().bot_computers_calls, ["update_base"]);
    assert!(!has_text(&h, "element control"));
}

/// main: a Mac older than macOS 14 says why and offers nothing to set up
#[test]
fn a_mac_older_than_macos_14_says_why_and_offers_nothing() {
    let h = mount(status(BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::HostOs }));
    assert!(has_text(&h, "Bot computers need macOS 14 or later on this Mac."));
    assert!(h.by_key(SET_UP_KEY).is_none());
    assert!(h.by_role("combobox", "Computers running at once").is_none());
}

/// rust-only: with Set up off, computers an earlier Aiden set up can only be removed, and the
/// question says there is no way back yet
#[test]
fn with_set_up_off_what_is_stored_can_only_be_removed() {
    let off = BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
    let mut stored = status(off.clone());
    stored.disk_used_bytes = 9_000_000_000;
    stored.vms = vec![vm("vm-1", "Research Linux", BotComputerRunState::Stopped)];
    let mut h = mount(stored);
    assert!(has_text(&h, BOT_COMPUTER_SET_UP_OFF));
    for key in [SET_UP_KEY, UPDATE_BASE_KEY, NEW_COMPUTER_KEY] {
        assert!(h.by_key(key).is_none(), "{key}");
    }
    h.click(REMOVE_EVERYTHING_KEY);
    h.settle();
    assert!(has_text(&h, "This version of Aiden can't set up new ones yet."));
    h.click(REMOVE_CONFIRM_KEY);
    h.settle();
    assert_eq!(h.state().bot_computers_changes, [BotComputersChange::RemoveEverything]);
    set_status(&mut h, status(off));
    finish(&mut h, Ok(()));
    assert!(h.by_key(REMOVE_EVERYTHING_KEY).is_none(), "nothing is left to remove");
}

/// ts: without the Bot computers capability the page asks main for nothing
#[test]
fn without_the_capability_the_page_asks_for_nothing() {
    fn page_only(s: &FakeSettingsHost, _cx: &mut rune::Cx<FakeSettingsHost>) -> rune::El {
        let look = <FakeSettingsHost as aiden_feature_settings::SettingsHost>::settings_look(s);
        aiden_feature_settings::bot_computers::page(s, &look)
    }
    let mut host = host(status(BotComputerSetupState::NotSetUp));
    host.capabilities.bot_computers = false;
    let mut h = Harness::mount(host, page_only, (900.0, 1200.0), false);
    h.settle();
    assert_eq!(h.state().bot_computers_status_reads.get(), 0);
    assert!(has_text(&h, "Bot computers need a Mac with Apple silicon."));
}

/// main: first-launch macOS removal notice displays freed GB and dismisses through IPC
#[test]
fn the_macos_removal_notice_names_the_freed_space_and_dismisses() {
    let mut moved = status(BotComputerSetupState::NotSetUp);
    moved.migration_notice = Some(BotComputersMigrationNotice { freed_bytes: 58_000_000_000 });
    let mut h = mount(moved);
    assert!(has_text(
        &h,
        "Bot computers now run Linux. Your Mac computers were removed and freed 58 GB. Set up to continue."
    ));
    h.click(DISMISS_NOTICE_KEY);
    assert_eq!(h.state().bot_computers_changes, [BotComputersChange::DismissMigrationNotice]);
    set_status(&mut h, status(BotComputerSetupState::NotSetUp));
    finish(&mut h, Ok(()));
    assert!(!has_text(&h, "Switched to Linux"));
}

/// main: Default for new Bots saves defaultComputerMode and Computers section manages VMs (create, rename, reset, delete)
#[test]
fn computers_are_created_renamed_reset_and_deleted_after_asking() {
    let shared = BotComputerVmStatus {
        kind: BotComputerKind::Shared,
        assigned_bot_ids: vec!["bot-1".to_owned(), "bot-2".to_owned()],
        active_bot_id: Some("bot-1".to_owned()),
        queued_bot_ids: vec!["bot-2".to_owned()],
        disk_used_bytes: Some(5_000_000_000),
        ..vm("shared", "Shared computer", BotComputerRunState::Running)
    };
    let research = BotComputerVmStatus {
        base_build: "20261101-1".to_owned(),
        outdated: true,
        disk_used_bytes: Some(4_000_000_000),
        ..vm("research", "Research Linux", BotComputerRunState::Stopped)
    };
    let mut both = status(ready(false));
    both.vms = vec![shared, research];
    let mut h = mount(both);
    assert!(has_text(&h, "Ada, Ben · 5 GB · In use by Ada · 1 waiting"));
    assert!(has_text(&h, "Outdated"));

    open_running(&mut h);
    let hint = h.by_role("button", "About shared Bot computers").expect("info button").key().to_owned();
    h.focus(&hint);
    h.press("Enter");
    assert!(has_text(&h, "with separate ~/bots/<dir> folders beside ~/Shared."));
    h.press("Escape");
    choose(&mut h, "Default for new Bots", "New computer for each Bot");
    assert_eq!(
        h.state().bot_computers_settings_patches,
        [BotComputersSettingsPatch {
            default_computer_mode: Some(BotComputerDefaultMode::Dedicated),
            ..Default::default()
        }]
    );

    h.click(NEW_COMPUTER_KEY);
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(CREATE_NAME_KEY));
    h.type_text("Dev box");
    h.click(&confirm_key(CREATE_DIALOG_KEY));
    assert_eq!(
        h.state().bot_computers_changes.last(),
        Some(&BotComputersChange::Create { name: Some("Dev box".to_owned()) })
    );
    h.settle();
    assert!(h.by_key(CREATE_DIALOG_KEY).is_some(), "it stays open while the clone runs");
    vms(&mut h, |vms| vms.push(vm("dev-box", "Dev box", BotComputerRunState::Stopped)));
    finish(&mut h, Ok(()));
    assert!(h.by_key(CREATE_DIALOG_KEY).is_none());

    h.click(&rename_key("research"));
    h.settle();
    h.press("mod+a");
    h.type_text("Lab Linux");
    h.press("Enter");
    assert_eq!(
        h.state().bot_computers_changes.last(),
        Some(&BotComputersChange::Rename { id: "research".to_owned(), name: "Lab Linux".to_owned() })
    );
    vms(&mut h, |vms| vms[1].name = "Lab Linux".to_owned());
    finish(&mut h, Ok(()));
    assert!(h.by_key(RENAME_DIALOG_KEY).is_none());

    let reset = h.by_role("button", "Reset Lab Linux").expect("Reset").key().to_owned();
    h.click(&reset);
    h.settle();
    h.click(&confirm_key(RESET_DIALOG_KEY));
    assert_eq!(h.state().bot_computers_changes.last(), Some(&BotComputersChange::Reset { id: "research".to_owned() }));
    finish(&mut h, Ok(()));

    h.focus(&delete_key("shared"));
    h.click(&delete_key("shared"));
    h.settle();
    h.click(&format!("{DELETE_DIALOG_KEY}-cancel"));
    h.settle();
    assert_eq!(h.focused(), Some(delete_key("shared")), "Cancel returns to the button that asked");

    h.click(&delete_key("shared"));
    h.settle();
    assert!(has_text(&h, "In use by Ada. Deleting interrupts active work."));
    assert!(has_text(&h, "2 Bots are currently assigned to Shared computer."));
    h.click(&confirm_key(DELETE_DIALOG_KEY));
    assert_eq!(h.state().bot_computers_changes.last(), Some(&BotComputersChange::Delete { id: "shared".to_owned() }));
    vms(&mut h, |vms| drop(vms.remove(0)));
    finish(&mut h, Ok(()));
    assert_eq!(h.focused(), Some(rename_key("research")), "focus moves to the row that took its place");
}

/// main: Computers section disables Reset/Delete while starting and reads live status at Delete confirm time
#[test]
fn a_starting_computer_waits_and_delete_shows_who_joined_meanwhile() {
    let mut two = status(ready(false));
    two.vms = vec![
        vm("booting", "Booting Linux", BotComputerRunState::Starting),
        vm("lab", "Lab Linux", BotComputerRunState::Stopped),
    ];
    let mut h = mount(two);
    assert!(is_disabled(&h, &reset_key("booting")));
    assert!(is_disabled(&h, &delete_key("booting")));

    h.click(&delete_key("lab"));
    h.settle();
    assert!(!has_text(&h, "currently assigned"));
    vms(&mut h, |vms| {
        vms[1].assigned_bot_ids = vec!["bot-1".to_owned()];
        vms[1].active_bot_id = Some("bot-1".to_owned());
    });
    h.settle();
    assert!(has_text(&h, "In use by Ada."));
    assert!(has_text(&h, "1 Bot is currently assigned"));
    h.click(&confirm_key(DELETE_DIALOG_KEY));
    assert_eq!(h.state().bot_computers_changes, [BotComputersChange::Delete { id: "lab".to_owned() }]);
}

/// A name that could not be saved stays in the dialog, so nothing typed is lost.
#[test]
fn a_refused_rename_keeps_the_dialog_and_says_why() {
    let mut one = status(ready(false));
    one.vms = vec![vm("lab", "Lab Linux", BotComputerRunState::Stopped)];
    let mut h = mount(one);
    h.click(&rename_key("lab"));
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(RENAME_NAME_KEY));
    h.press("mod+a");
    h.type_text("Shared computer");
    h.press("Enter");
    h.press("Enter");
    assert_eq!(h.state().bot_computers_changes.len(), 1, "one rename at a time");
    finish(&mut h, Err("Another computer has this name."));
    assert!(h.state().errors().contains(&"Another computer has this name."));
    assert!(h.by_key(RENAME_DIALOG_KEY).is_some());
    h.press("Enter");
    assert_eq!(h.state().bot_computers_changes.len(), 2, "it can be tried again");
}

/// A computer another window deleted while Delete was asking is not deleted by name.
#[test]
fn confirming_delete_of_a_computer_that_is_gone_does_nothing() {
    let mut one = status(ready(false));
    one.vms = vec![vm("lab", "Lab Linux", BotComputerRunState::Stopped)];
    let mut h = mount(one);
    h.click(&delete_key("lab"));
    h.settle();
    vms(&mut h, Vec::clear);
    h.settle();
    h.click(&confirm_key(DELETE_DIALOG_KEY));
    h.settle();
    assert!(h.state().bot_computers_changes.is_empty());
    assert!(h.by_key(DELETE_DIALOG_KEY).is_none());
    assert!(has_text(&h, "No computers yet"));
}

/// Rust-only: a failed status read offers Try again
#[test]
fn a_failed_status_read_offers_try_again() {
    let mut broken = host(status(BotComputerSetupState::NotSetUp));
    broken.bot_computers_status = Some(Err("The state file can't be read.".to_owned()));
    let mut h = crate::mount_shell(broken);
    h.settle();
    assert!(has_text(&h, "Couldn't check Bot computers"));
    assert!(has_text(&h, "The state file can't be read."));
    h.click(STATUS_RETRY_KEY);
    assert_eq!(h.state().bot_computers_calls, ["retry_status"]);
}
