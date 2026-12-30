//! port-of: renderer/main/bots/bot-computer-section.test.tsx

use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerController, BotComputerKind, BotComputerRunState,
    BotComputerSetupState, BotComputerStatus, BotComputerVmStatus, BotComputersRequirements, BotComputersSettings,
    BotComputersStatus,
};
use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::computer_section::{
    BotComputerSectionAction, BotComputerSectionState, BotComputerSectionView, BotComputerWork, CONFIRM_CANCEL_KEY,
    CONFIRM_OK_KEY, GIVE_KEY, OPEN_SETTINGS_KEY, PICKER_KEY, REMOVE_KEY, RESET_KEY, STOP_KEY, bot_computer_section,
    left_behind_notice,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use super::{all_text, click_role, has_role_name, kit, mount_with, states};

const BUILD: &str = "20261123-2671";

fn ready() -> BotComputerSetupState {
    BotComputerSetupState::Ready {
        base_version: "13".to_owned(),
        base_build: BUILD.to_owned(),
        update_available: false,
        element_control: Some(true),
    }
}

/// Ada's computer: `id` is its id, and its name says whose it is.
fn computer(id: &str, name: &str, state: BotComputerRunState) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: "bot-1".to_owned(),
        vm_name: format!("aiden-vm-{id}"),
        computer_id: id.to_owned(),
        computer_name: name.to_owned(),
        shared: id == BOT_COMPUTER_SHARED_ID,
        state,
        base_build: BUILD.to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }
}

fn own(state: BotComputerRunState) -> BotComputerStatus {
    computer("aiden-bot-0123456789abcdef", "Ada's computer", state)
}

fn vm(id: &str, name: &str, bots: &[&str]) -> BotComputerVmStatus {
    BotComputerVmStatus {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: if id == BOT_COMPUTER_SHARED_ID { BotComputerKind::Shared } else { BotComputerKind::Dedicated },
        vm_name: format!("aiden-vm-{id}"),
        state: BotComputerRunState::Stopped,
        base_build: BUILD.to_owned(),
        outdated: false,
        assigned_bot_ids: bots.iter().map(|bot| (*bot).to_owned()).collect(),
        active_bot_id: None,
        queued_bot_ids: Vec::new(),
        disk_used_bytes: None,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
    }
}

fn status(
    setup: BotComputerSetupState,
    computers: Vec<BotComputerStatus>,
    vms: Vec<BotComputerVmStatus>,
) -> BotComputersStatus {
    BotComputersStatus {
        setup,
        settings: BotComputersSettings::default(),
        disk_used_bytes: 0,
        free_disk_bytes: None,
        vms,
        computers,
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

/// The section and the work it asked of its host.
struct State {
    section: BotComputerSectionState,
    asked: Vec<BotComputerWork>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    let on_action: ActionCallback<State, BotComputerSectionAction> =
        Rc::new(|s: &mut State, action| s.asked.extend(s.section.apply(action)));
    bot_computer_section(
        &s.section,
        &on_action,
        BotComputerSectionView { viewport: (900.0, 700.0), m: &m, p: &p, t: &t },
    )
}

fn mount(status: BotComputersStatus) -> Harness<State> {
    let section = BotComputerSectionState {
        bot_id: "bot-1".to_owned(),
        bot_name: "Ada".to_owned(),
        supported: true,
        status: Some(status),
        bot_names: [("bot-1", "Ada"), ("bot-2", "Ben")].map(|(id, name)| (id.to_owned(), name.to_owned())).into(),
        ..BotComputerSectionState::default()
    };
    mount_with(State { section, asked: Vec::new() }, view)
}

/// The host did the work and read the status again.
fn show(h: &mut Harness<State>, status: BotComputersStatus) {
    h.update(|s, _| {
        s.section.acting = false;
        s.section.status = Some(status);
    });
    h.settle();
}

fn click(h: &mut Harness<State>, key: &str) {
    assert!(h.click(key), "no {key}");
    h.settle();
}

fn pick(h: &mut Harness<State>, name: &str) {
    click(h, PICKER_KEY);
    assert!(click_role(h, "menuitemradio", name), "no {name} in the picker");
    h.settle();
}

fn disabled(h: &Harness<State>, name: &str) -> bool {
    states(h, "button", name).iter().any(|state| state == "disabled")
}

/// ts: with a ready base, Give makes the Bot a computer and the section shows its state
#[test]
fn with_a_ready_base_give_makes_the_bot_a_computer_and_the_section_shows_its_state() {
    let mut h = mount(status(ready(), vec![], vec![]));
    assert!(all_text(&h).contains("Give Ada a Linux computer, apart from yours."));
    click(&mut h, GIVE_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::Give]);
    assert!(disabled(&h, "Give a computer"), "one computer per press");
    show(&mut h, status(ready(), vec![own(BotComputerRunState::Stopped)], vec![]));
    assert!(all_text(&h).contains("Ada's computer is off. It starts when Ada needs it."));
    assert!(!has_role_name(&h, "button", "Give a computer"));
    assert!(has_role_name(&h, "button", "Reset"));
    assert!(has_role_name(&h, "button", "Remove"));
}

/// ts: a running computer can be stopped, and a waiting one says it is waiting for another Bot's
#[test]
fn a_running_computer_can_be_stopped_and_a_waiting_one_says_what_for() {
    let running =
        BotComputerStatus { activity: Some("Opening Chromium".to_owned()), ..own(BotComputerRunState::Running) };
    let mut h = mount(status(ready(), vec![running], vec![]));
    let text = all_text(&h);
    assert!(text.contains("Ada's computer is running."));
    assert!(text.contains("Opening Chromium"));
    click(&mut h, STOP_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::Stop], "nobody else uses it, so nothing is asked");
    show(&mut h, status(ready(), vec![own(BotComputerRunState::WaitingForSlot)], vec![]));
    assert!(all_text(&h).contains("Waiting for another Bot's computer"));
}

/// ts: Reset and Remove each ask first, and only the confirmed one reaches main
#[test]
fn reset_and_remove_each_ask_first_and_only_the_confirmed_one_reaches_the_host() {
    let old = BotComputerStatus { outdated: true, ..own(BotComputerRunState::Stopped) };
    let mut h = mount(status(ready(), vec![old], vec![]));
    assert!(all_text(&h).contains("Made from an older base"));

    click(&mut h, RESET_KEY);
    assert!(has_role_name(&h, "alertdialog", "Reset Ada's computer?"));
    assert!(all_text(&h).contains("Files in Ada's Computer folder stay"));
    click(&mut h, CONFIRM_CANCEL_KEY);
    assert!(h.state().asked.is_empty());
    assert_eq!(h.focused().as_deref(), Some(RESET_KEY));

    click(&mut h, RESET_KEY);
    click(&mut h, CONFIRM_OK_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::Reset]);
    show(&mut h, status(ready(), vec![own(BotComputerRunState::Stopped)], vec![]));
    assert!(!all_text(&h).contains("Made from an older base"));

    click(&mut h, REMOVE_KEY);
    click(&mut h, CONFIRM_OK_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::Reset, BotComputerWork::Remove]);
}

/// ts: before Bot computers are set up, the section sends the person to Settings
#[test]
fn before_bot_computers_are_set_up_the_section_sends_the_person_to_settings() {
    let mut h = mount(status(BotComputerSetupState::NotSetUp, vec![], vec![]));
    assert!(!has_role_name(&h, "combobox", "Linux computer"));
    click(&mut h, OPEN_SETTINGS_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::OpenSettings]);
}

/// ts: without the Bot computers capability there is no Computer section and no IPC
#[test]
fn without_the_capability_there_is_no_section() {
    let mut h = mount(status(ready(), vec![], vec![]));
    h.update(|s, _| s.section.supported = false);
    h.settle();
    assert_eq!(all_text(&h), "");
}

/// main: Linux computer picker switches between Shared computer, existing VMs, and + New computer, and shows queue status
#[test]
fn the_picker_switches_computers_and_the_section_shows_the_queue() {
    let waiting = BotComputerStatus {
        active_bot_id: Some("bot-2".to_owned()),
        queue_position: Some(1),
        ..computer(BOT_COMPUTER_SHARED_ID, "Shared computer", BotComputerRunState::Running)
    };
    let vms = || {
        vec![vm(BOT_COMPUTER_SHARED_ID, "Shared computer", &["bot-1", "bot-2"]), vm("research", "Research Linux", &[])]
    };
    let mut h = mount(status(ready(), vec![waiting], vms()));
    assert!(all_text(&h).contains("Waiting for Ben on Shared computer (queue #1)."));

    pick(&mut h, "Shared computer");
    assert!(h.state().asked.is_empty(), "it is already there");
    pick(&mut h, "Research Linux");
    assert_eq!(
        h.state().asked,
        [BotComputerWork::Assign {
            target: BotComputerAssignTarget::Existing { computer_id: "research".to_owned() },
            leaving: None,
        }],
        "the shared computer is not left behind"
    );

    let research = computer("research", "Research Linux", BotComputerRunState::Stopped);
    let mut after = vms();
    after[1].assigned_bot_ids = vec!["bot-1".to_owned()];
    show(&mut h, status(ready(), vec![research], after));
    pick(&mut h, "+ New computer");
    assert_eq!(
        h.state().asked.last(),
        Some(&BotComputerWork::Assign {
            target: BotComputerAssignTarget::New { name: None },
            leaving: Some("Research Linux".to_owned()),
        })
    );
    assert_eq!(
        left_behind_notice("Research Linux"),
        "Research Linux stays in Settings → Devices & Bots → Bot computers until you delete it there."
    );
}

/// Off asks what Remove asks: the picker is another way to the same question.
#[test]
fn choosing_off_asks_before_it_removes() {
    let mut h = mount(status(ready(), vec![own(BotComputerRunState::Stopped)], vec![]));
    pick(&mut h, "Off");
    assert!(has_role_name(&h, "alertdialog", "Remove Ada's computer?"));
    assert!(h.state().asked.is_empty());
}

/// main: joining a VM already used by another Bot and stopping an active shared VM both ask for confirmation first
#[test]
fn joining_and_stopping_a_computer_others_use_both_ask_first() {
    let shared = BotComputerStatus {
        active_bot_id: Some("bot-2".to_owned()),
        ..computer(BOT_COMPUTER_SHARED_ID, "Shared computer", BotComputerRunState::Running)
    };
    let vms = || {
        vec![vm(BOT_COMPUTER_SHARED_ID, "Shared computer", &["bot-1", "bot-2"]), vm("vm-ben", "Ben's Lab", &["bot-2"])]
    };
    let mut h = mount(status(ready(), vec![shared.clone()], vms()));
    assert!(all_text(&h).contains("Ben is currently using Shared computer."));
    click(&mut h, STOP_KEY);
    assert!(all_text(&h).contains("Stopping it interrupts active work for every Bot assigned to it."));
    assert!(h.state().asked.is_empty());
    click(&mut h, CONFIRM_OK_KEY);
    assert_eq!(h.state().asked, [BotComputerWork::Stop]);

    show(&mut h, status(ready(), vec![shared], vms()));
    pick(&mut h, "Ben's Lab");
    let text = all_text(&h);
    assert!(has_role_name(&h, "alertdialog", "Use Ben's Lab for Ada?"));
    assert!(text.contains("Ben's Lab is already used by Ben."));
    assert!(text.contains("share one Linux desktop, user (aiden-bot), and Chromium sign-ins"));
    assert_eq!(h.state().asked.len(), 1);
    click(&mut h, CONFIRM_OK_KEY);
    assert_eq!(
        h.state().asked.last(),
        Some(&BotComputerWork::Assign {
            target: BotComputerAssignTarget::Existing { computer_id: "vm-ben".to_owned() },
            leaving: None,
        })
    );
}

/// main: sole-assigned pool VM Remove discloses workspace deletion, confirmed Reset passes force: true, and 1 co-tenant Stop uses singular verb
#[test]
fn remove_says_which_files_go_and_a_shared_computer_is_only_left() {
    let solo = computer("vm-solo", "Solo Linux", BotComputerRunState::Running);
    let mut h = mount(status(ready(), vec![solo], vec![vm("vm-solo", "Solo Linux", &["bot-1"])]));
    click(&mut h, REMOVE_KEY);
    assert!(
        all_text(&h).contains("deletes this virtual machine and its mounted workspace folder (~/Shared and ~/bots)")
    );
    click(&mut h, CONFIRM_CANCEL_KEY);

    let shared = computer(BOT_COMPUTER_SHARED_ID, "Shared computer", BotComputerRunState::Running);
    let vms = vec![vm(BOT_COMPUTER_SHARED_ID, "Shared computer", &["bot-1", "bot-2"])];
    show(&mut h, status(ready(), vec![shared], vms));
    assert!(all_text(&h).contains("Bots on Shared computer share one Linux desktop"));
    click(&mut h, STOP_KEY);
    assert!(all_text(&h).contains("Ben also uses Shared computer."));
    click(&mut h, CONFIRM_CANCEL_KEY);
    click(&mut h, REMOVE_KEY);
    assert!(has_role_name(&h, "alertdialog", "Disconnect Ada from Shared computer?"));
    assert!(all_text(&h).contains("Shared computer stays for other Bots"));
}

/// Rust-only: a failed read offers Try again
#[test]
fn a_failed_read_offers_try_again() {
    let mut h = mount(status(ready(), vec![], vec![]));
    h.update(|s, _| {
        s.section.status = None;
        s.section.status_error = true;
    });
    h.settle();
    assert!(all_text(&h).contains("Aiden couldn't check Ada's computer."));
    assert!(click_role(&mut h, "button", "Try again"));
    assert_eq!(h.state().asked, [BotComputerWork::Refresh]);
}
