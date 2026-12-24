//! port-of: renderer/main/bots/bot-computer-section.test.tsx

use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BotComputerController, BotComputerRunState, BotComputerSetupState, BotComputerStatus,
    BotComputerUnsupportedReason, BotComputersRequirements, BotComputersSettings, BotComputersStatus,
};
use aiden_feature_bots_pages::computer_section::{
    BotComputerSectionAction, BotComputerSectionState, bot_computer_section,
};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with};

fn ready_setup() -> BotComputerSetupState {
    BotComputerSetupState::Ready {
        base_version: "26.6.2".to_owned(),
        base_build: "25G83".to_owned(),
        update_available: false,
        element_control: None,
        element_control_note: None,
    }
}

fn make_computer(state: BotComputerRunState, outdated: bool, activity: Option<&str>) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: "bot-1".to_owned(),
        vm_name: "aiden-bot-0123456789abcdef".to_owned(),
        state,
        base_build: "25G83".to_owned(),
        outdated,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: activity.map(str::to_owned),
    }
}

fn make_status(setup: BotComputerSetupState, computers: Vec<BotComputerStatus>) -> BotComputersStatus {
    BotComputersStatus {
        set_up_off: false,
        setup,
        settings: BotComputersSettings::default(),
        disk_used_bytes: 0,
        free_disk_bytes: None,
        computers,
        requirements: BotComputersRequirements {
            download_bytes: 19_772_231_540,
            base_disk_bytes: 50_000_000_000,
            setup_free_bytes: 84_196_731_252,
            memory_per_computer_bytes: 8 * 1024 * 1024 * 1024,
            base_version: "26.6.2".to_owned(),
        },
    }
}

struct State {
    section: BotComputerSectionState,
    sent: Vec<String>,
    navigated_settings: Option<String>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_computer_section(
        &s.section,
        Rc::new(|st: &mut State, action: BotComputerSectionAction| match action {
            BotComputerSectionAction::Give => {
                st.sent.push("botComputers:give".to_owned());
                if let Some(status) = st.section.status.as_mut() {
                    status.computers.push(make_computer(BotComputerRunState::Stopped, false, None));
                }
            }
            BotComputerSectionAction::Stop => {
                st.sent.push("botComputers:stop".to_owned());
            }
            BotComputerSectionAction::OpenConfirm(kind) => {
                st.section.confirm = Some(kind);
            }
            BotComputerSectionAction::CancelConfirm => {
                st.section.confirm = None;
            }
            BotComputerSectionAction::ConfirmReset => {
                st.section.confirm = None;
                st.sent.push("botComputers:reset".to_owned());
                if let Some(status) = st.section.status.as_mut() {
                    status.computers.retain(|c| c.bot_id != "bot-1");
                    let mut fresh = make_computer(BotComputerRunState::Stopped, false, None);
                    fresh.base_build = "25G90".to_owned();
                    status.computers.push(fresh);
                }
            }
            BotComputerSectionAction::ConfirmRemove => {
                st.section.confirm = None;
                st.sent.push("botComputers:remove".to_owned());
                if let Some(status) = st.section.status.as_mut() {
                    status.computers.retain(|c| c.bot_id != "bot-1");
                }
            }
            BotComputerSectionAction::OpenSettings => {
                st.navigated_settings = Some("botComputers".to_owned());
            }
            BotComputerSectionAction::RetryStatus => {}
        }),
        &p,
        &t,
    )
}

/// ts: with a ready base, Give makes the Bot a computer and the section shows its state
#[test]
fn with_a_ready_base_give_makes_the_bot_a_computer_and_the_section_shows_its_state() {
    let mut h = mount_with(
        State {
            section: BotComputerSectionState {
                bot_id: "bot-1".to_owned(),
                bot_name: "Ada".to_owned(),
                supported: true,
                status: Some(make_status(ready_setup(), vec![])),
                status_error: false,
                acting: false,
                confirm: None,
            },
            sent: Vec::new(),
            navigated_settings: None,
        },
        view,
    );
    h.click("bot-computer-give");
    h.settle();
    assert!(all_text(&h).contains("Ada's computer is off. It starts when Ada needs it."));
    assert_eq!(h.state().sent, vec!["botComputers:give"]);
    assert!(!has_role_name(&h, "button", "Give a computer"));
    assert!(has_role_name(&h, "button", "Reset"));
    assert!(has_role_name(&h, "button", "Remove"));
}

/// ts: a running computer can be stopped, and a waiting one says it is waiting for another Bot's
#[test]
fn a_running_computer_can_be_stopped_and_a_waiting_one_says_it_is_waiting_for_another_bots() {
    let mut h = mount_with(
        State {
            section: BotComputerSectionState {
                bot_id: "bot-1".to_owned(),
                bot_name: "Ada".to_owned(),
                supported: true,
                status: Some(make_status(
                    ready_setup(),
                    vec![make_computer(BotComputerRunState::Running, false, Some("Opening Safari"))],
                )),
                status_error: false,
                acting: false,
                confirm: None,
            },
            sent: Vec::new(),
            navigated_settings: None,
        },
        view,
    );
    let txt = all_text(&h);
    assert!(txt.contains("Ada's computer is running."));
    assert!(txt.contains("Opening Safari"));

    h.click("bot-computer-stop");
    h.settle();
    assert_eq!(h.state().sent, vec!["botComputers:stop"]);

    h.update(|s, _| {
        s.section.status =
            Some(make_status(ready_setup(), vec![make_computer(BotComputerRunState::WaitingForSlot, false, None)]));
    });
    h.settle();
    assert!(all_text(&h).contains("Waiting for another Bot's computer"));
}

/// ts: Reset and Remove each ask first, and only the confirmed one reaches main
#[test]
fn reset_and_remove_each_ask_first_and_only_the_confirmed_one_reaches_main() {
    let mut h = mount_with(
        State {
            section: BotComputerSectionState {
                bot_id: "bot-1".to_owned(),
                bot_name: "Ada".to_owned(),
                supported: true,
                status: Some(make_status(ready_setup(), vec![make_computer(BotComputerRunState::Stopped, true, None)])),
                status_error: false,
                acting: false,
                confirm: None,
            },
            sent: Vec::new(),
            navigated_settings: None,
        },
        view,
    );
    assert!(all_text(&h).contains("Made from an older base"));

    h.click("bot-computer-reset");
    h.settle();
    assert!(all_text(&h).contains("Files in Ada's Computer folder stay"));
    h.click("bot-computer-confirm-cancel");
    h.settle();
    assert!(h.state().sent.is_empty());

    h.click("bot-computer-reset");
    h.settle();
    h.click("bot-computer-confirm-ok");
    h.settle();
    assert_eq!(h.state().sent, vec!["botComputers:reset"]);
    assert!(!all_text(&h).contains("Made from an older base"));

    h.click("bot-computer-remove");
    h.settle();
    h.click("bot-computer-confirm-ok");
    h.settle();
    assert_eq!(h.state().sent, vec!["botComputers:reset", "botComputers:remove"]);
    assert!(has_role_name(&h, "button", "Give a computer"));
}

/// ts: before Bot computers are set up, the section sends the person to Settings
#[test]
fn before_bot_computers_are_set_up_the_section_sends_the_person_to_settings() {
    let mut h = mount_with(
        State {
            section: BotComputerSectionState {
                bot_id: "bot-1".to_owned(),
                bot_name: "Ada".to_owned(),
                supported: true,
                status: Some(make_status(BotComputerSetupState::NotSetUp, vec![])),
                status_error: false,
                acting: false,
                confirm: None,
            },
            sent: Vec::new(),
            navigated_settings: None,
        },
        view,
    );
    h.click("bot-computer-open-settings");
    h.settle();
    assert_eq!(h.state().navigated_settings.as_deref(), Some("botComputers"));
}

/// ts: without the Bot computers capability there is no Computer section and no IPC
#[test]
fn without_the_bot_computers_capability_there_is_no_computer_section_and_no_ipc() {
    let h = mount_with(
        State {
            section: BotComputerSectionState {
                bot_id: "bot-1".to_owned(),
                bot_name: "Ada".to_owned(),
                supported: false,
                status: None,
                status_error: false,
                acting: false,
                confirm: None,
            },
            sent: Vec::new(),
            navigated_settings: None,
        },
        view,
    );
    assert!(!all_text(&h).contains("Computer"));
    assert!(h.state().sent.is_empty());
}

/// rust-only: with Set up off, a Bot without a computer is told why, and a Bot that has one keeps it
#[test]
fn set_up_off_explains_and_keeps_an_existing_computer() {
    let mount = |computers: Vec<BotComputerStatus>| {
        let off = BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
        mount_with(
            State {
                section: BotComputerSectionState {
                    bot_id: "bot-1".to_owned(),
                    bot_name: "Ada".to_owned(),
                    supported: true,
                    status: Some(make_status(off, computers)),
                    status_error: false,
                    acting: false,
                    confirm: None,
                },
                sent: Vec::new(),
                navigated_settings: None,
            },
            view,
        )
    };
    let without = mount(Vec::new());
    assert!(all_text(&without).contains(BOT_COMPUTER_SET_UP_OFF));
    assert!(without.by_key("bot-computer-open-settings").is_none());
    assert!(without.by_key("bot-computer-give").is_none());

    let with = mount(vec![make_computer(BotComputerRunState::Stopped, false, None)]);
    assert!(!all_text(&with).contains(BOT_COMPUTER_SET_UP_OFF));
    assert!(with.by_key("bot-computer-unsupported").is_none());
}
