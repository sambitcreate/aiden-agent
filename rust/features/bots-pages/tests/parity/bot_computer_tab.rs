//! port-of: renderer/main/bots/bot-computer-tab.test.tsx

use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_ID, BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus,
    BotComputerViewerRequest,
};
use aiden_feature_bots_pages::browser_tab::{BotBrowserTabInfo, BotBrowserTabState, BotPanelTab};
use aiden_feature_bots_pages::computer_tab::{
    BotComputerFloatPlace, BotComputerInput, BotComputerMarks, BotComputerTabAction, BotComputerTabState,
    bot_computer_float_view, bot_computer_tab_view,
};
use aiden_feature_bots_pages::panel_overview::{bot_browser_overview_section, bot_computer_overview_section};
use rune::{Cx, El, col, el};

use super::{all_text, has_role_name, kit, mount_with, subtree_text};

const VM: &str = "aiden-bot-0123456789abcdef";

fn make_computer(
    state: BotComputerRunState,
    controller: BotComputerController,
    activity: Option<&str>,
) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: "bot-1".to_owned(),
        vm_name: VM.to_owned(),
        computer_id: VM.to_owned(),
        computer_name: "Planner's computer".to_owned(),
        shared: false,
        state,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller,
        activity: activity.map(str::to_owned),
        active_bot_id: None,
        queue_position: None,
    }
}

/// The computer other Bots use too, whose turn it is, and Planner's place in line.
fn shared_computer(active: Option<&str>, place: Option<usize>, activity: Option<&str>) -> BotComputerStatus {
    BotComputerStatus {
        vm_name: "aiden-vm-shared".to_owned(),
        computer_id: BOT_COMPUTER_SHARED_ID.to_owned(),
        computer_name: "Shared computer".to_owned(),
        shared: true,
        active_bot_id: active.map(str::to_owned),
        queue_position: place,
        ..make_computer(BotComputerRunState::Running, BotComputerController::Bot, activity)
    }
}

struct State {
    tab: BotComputerTabState,
    take_over_calls: usize,
    give_back_calls: usize,
    pointer_polls: usize,
    inputs: Vec<BotComputerInput>,
}

/// The card Activity shows while the Bot has a computer; pressing it opens the Computer view.
fn computer_card<S: 'static>(tab: &BotComputerTabState, access: fn(&mut S) -> &mut BotComputerTabState) -> El {
    let (p, t, _) = kit();
    let open: aiden_feature_bots_pages::SimpleCallback<S> = Rc::new(move |s| access(s).open_from_activity());
    tab.computer.as_ref().map_or_else(el, |computer| {
        bot_computer_overview_section(&tab.bot_name, computer, el(), open, (true, 0.0), &p, &t)
    })
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    let cb: aiden_feature_bots_pages::ActionCallback<State, BotComputerTabAction> =
        Rc::new(|st: &mut State, action: BotComputerTabAction| match action {
            BotComputerTabAction::StartComputer => st.tab.start(),
            BotComputerTabAction::TakeOver => {
                st.take_over_calls += 1;
                if let Some(c) = st.tab.computer.as_mut() {
                    c.controller = BotComputerController::Person;
                    c.activity = None;
                }
                st.tab.pointer = None;
            }
            BotComputerTabAction::GiveBack => {
                st.give_back_calls += 1;
                if let Some(c) = st.tab.computer.as_mut() {
                    c.controller = BotComputerController::Bot;
                }
                st.pointer_polls += 1;
            }
            BotComputerTabAction::FloatOverChat => st.tab.float_over_chat(),
            BotComputerTabAction::DockInPanel => st.tab.dock_in_panel(),
            BotComputerTabAction::CloseFloating => st.tab.close_floating(),
            BotComputerTabAction::ScreenInput(input) => {
                st.inputs.push(input);
                st.tab.on_screen_input();
                if let Some(c) = st.tab.computer.as_mut()
                    && c.controller != BotComputerController::Person
                {
                    c.controller = BotComputerController::Person;
                }
            }
            BotComputerTabAction::ReconnectScreen => st.tab.reconnect_stream(),
        });
    let float = BotComputerFloatPlace { rect: [40.0, 300.0, 480.0, 336.0], chrome: 36.0, place: None };
    let floating = bot_computer_float_view(&s.tab, cb.clone(), float, marks(), &p, &t);
    let panel = if s.tab.active_tab == BotPanelTab::Computer {
        bot_computer_tab_view(&s.tab, cb, marks(), &p, &t)
    } else {
        computer_card(&s.tab, |st: &mut State| &mut st.tab)
    };
    col().child(panel).children(floating)
}

fn make_state(supported: bool, panel_open: bool, saved_tab: BotPanelTab) -> State {
    State {
        tab: BotComputerTabState::new("bot-1", "Planner", supported, panel_open, saved_tab),
        take_over_calls: 0,
        give_back_calls: 0,
        pointer_polls: 0,
        inputs: Vec::new(),
    }
}

/// Nothing moves and no Bot has a face.
fn marks() -> BotComputerMarks {
    BotComputerMarks { avatar: el(), reduced: true, clock: 0.0 }
}

/// ts: Computer is never offered where this Mac has no Bot computers, and main is never asked
#[test]
fn computer_is_never_offered_where_this_mac_has_no_bot_computers_and_main_is_never_asked() {
    let mut st = make_state(false, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)));
    assert_eq!(st.tab.active_tab, BotPanelTab::Activity);
    assert!(st.tab.computer.is_none());
    assert!(st.tab.viewer_grants_requested.is_empty());
}

/// ts: Computer card joins Activity while the Bot has a computer, and a saved Computer view falls back once it is gone
#[test]
fn computer_card_joins_activity_while_the_bot_has_a_computer_and_a_saved_computer_view_falls_back_once_it_is_gone() {
    let mut h = mount_with(make_state(true, true, BotPanelTab::Computer), view);
    assert_eq!(h.state().tab.active_tab, BotPanelTab::Activity);

    h.update(|s, _| {
        s.tab.on_computer_status(Some(make_computer(BotComputerRunState::Stopped, BotComputerController::Bot, None)))
    });
    h.settle();
    assert_eq!(h.state().tab.active_tab, BotPanelTab::Computer);

    h.update(|s, _| s.tab.back_to_activity());
    h.settle();
    assert!(all_text(&h).contains("Asleep"));

    h.update(|s, _| s.tab.on_computer_status(None));
    h.settle();
    assert!(!all_text(&h).contains("Planner's computer"));
}

/// ts: a Computer view restored at launch never starts the computer; the person opening it from Activity does
#[test]
fn a_computer_view_restored_at_launch_never_starts_the_computer_the_person_opening_it_from_activity_does() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Stopped, BotComputerController::Bot, None)));
    let mut h = mount_with(st, view);
    assert_eq!(h.state().tab.active_tab, BotPanelTab::Computer);
    assert!(all_text(&h).contains("Planner's computer is off"));
    assert!(has_role_name(&h, "button", "Start"));
    assert!(h.state().tab.viewer_grants_requested.is_empty(), "nothing started on its own");

    h.update(|s, _| s.tab.back_to_activity());
    h.settle();
    h.click("bot-computer-card");
    h.settle();
    assert_eq!(h.state().tab.viewer_grants_requested, vec![BotComputerViewerRequest { start: true }]);
    assert!(all_text(&h).contains("Starting Planner's computer…"));

    h.update(|s, _| {
        s.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)))
    });
    h.settle();
    assert!(!all_text(&h).contains("Starting Planner's computer…"));
    assert_eq!(
        h.state().tab.viewer_grants_requested,
        vec![BotComputerViewerRequest { start: true }, BotComputerViewerRequest { start: false }]
    );
}

/// ts: while the Bot drives, the screen is read-only with its avatar at the last action point, and Take over and Give back hand it across
#[test]
fn while_the_bot_drives_the_screen_is_read_only_with_its_avatar_at_the_last_action_point_and_take_over_and_give_back_hand_it_across()
 {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(
        BotComputerRunState::Running,
        BotComputerController::Bot,
        Some("Clicking Save"),
    )));
    st.tab.pointer = Some(BotComputerPointer { x: 256.0, y: 576.0, width: 1024.0, height: 768.0 });
    let mut h = mount_with(st, view);
    let txt = all_text(&h);
    assert!(txt.contains("Planner is using it · Click or type to take over"));
    assert!(txt.contains("Clicking Save"));
    assert_eq!(h.state().tab.pointer_percent(), Some(("25%".to_owned(), "75%".to_owned())));

    h.click("bot-computer-take-over");
    h.settle();
    assert_eq!(h.state().take_over_calls, 1);
    assert!(has_role_name(&h, "button", "Give back"));
    assert!(all_text(&h).contains("You're using Planner's computer"));
    assert_eq!(h.state().tab.pointer_percent(), None);

    h.click("bot-computer-give-back");
    h.settle();
    assert_eq!(h.state().give_back_calls, 1);
    assert!(has_role_name(&h, "button", "Take over"));
    assert!(h.state().pointer_polls > 0);
}

/// ts: a failed start says why and offers Try again
#[test]
fn a_failed_start_says_why_and_offers_try_again() {
    let mut st = make_state(true, true, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Stopped, BotComputerController::Bot, None)));
    st.tab.open_from_activity();
    st.tab.fail_start("Not enough free memory to start Planner's computer.");
    let mut h = mount_with(st, view);
    assert!(all_text(&h).contains("Not enough free memory"));
    assert!(super::click_role(&mut h, "button", "Try again"));
    h.settle();
    let start = BotComputerViewerRequest { start: true };
    assert_eq!(h.state().tab.viewer_grants_requested, vec![start, start]);
    assert!(!all_text(&h).contains("Not enough free memory"));
}

/// ts: Float over chat moves the screen over the chat, and Escape or Dock brings it back to the tab
#[test]
fn float_over_chat_moves_the_screen_over_the_chat_and_escape_or_dock_brings_it_back_to_the_tab() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)));
    let mut h = mount_with(st, view);
    h.click("bot-computer-float-btn");
    h.settle();
    assert!(h.state().tab.floating);
    assert!(all_text(&h).contains("Planner's computer is floating over the chat"));
    assert!(has_role_name(&h, "button", "Dock Planner's computer in the Bot panel"));

    h.click("bot-computer-dock");
    h.settle();
    assert!(!h.state().tab.floating);
    assert_eq!(h.state().tab.active_tab, BotPanelTab::Computer);
}

/// ts: Open Planner's computer on a sign-in card moves the person into the Computer tab, held for them
#[test]
fn open_planners_computer_on_a_sign_in_card_moves_the_person_into_the_computer_tab_held_for_them() {
    let mut st = make_state(true, false, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Person, None)));
    st.tab.on_person_open_handoff("wait-s");
    assert_eq!(st.tab.active_tab, BotPanelTab::Computer);
    assert!(st.tab.focus_moved_to_panel);
    let h = mount_with(st, view);
    assert!(has_role_name(&h, "button", "Give back"));
}

/// ts: Finish on your Mac from a phone brings Planner's computer forward here once, without taking focus
#[test]
fn finish_on_your_mac_from_a_phone_brings_planners_computer_forward_here_once_without_taking_focus() {
    let mut st = make_state(true, false, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)));
    st.tab.on_phone_handoff_takeover("wait-p", true);
    assert!(!st.tab.panel_open);

    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Person, None)));
    st.tab.on_phone_handoff_takeover("wait-p", true);
    assert!(st.tab.panel_open);
    assert_eq!(st.tab.active_tab, BotPanelTab::Computer);
    assert!(!st.tab.focus_moved_to_panel);

    // Once shown, switching away to Library and toggling controller does not pull back to Computer.
    st.tab.active_tab = BotPanelTab::Library;
    st.tab.on_phone_handoff_takeover("wait-p", true);
    assert_eq!(st.tab.active_tab, BotPanelTab::Library);
}

/// ts: Finish on your Mac for a step on Planner's computer brings the computer forward here too
#[test]
fn finish_on_your_mac_for_a_step_on_planners_computer_brings_the_computer_forward_here_too() {
    let mut st = make_state(true, false, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Person, None)));
    st.tab.on_phone_handoff_takeover("wait-a", true);
    assert!(st.tab.panel_open);
    assert_eq!(st.tab.active_tab, BotPanelTab::Computer);
    assert!(!st.tab.focus_moved_to_panel);
}

/// ts: reopening a chat whose remembered view still shows a sign-in answered since never pulls the panel to Computer
#[test]
fn reopening_a_chat_whose_remembered_view_still_shows_a_sign_in_answered_since_never_pulls_the_panel_to_computer() {
    let mut st = make_state(true, false, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Person, None)));
    // Remembered (non-live) snapshot never opens the panel!
    st.tab.on_phone_handoff_takeover("wait-r", false);
    assert!(!st.tab.panel_open);
    assert_eq!(st.tab.active_tab, BotPanelTab::Activity);
}

/// rust-only: a computer already running asks only to be watched, once each time its screen mounts
#[test]
fn a_running_computer_asks_for_one_watch_only_grant_each_time_its_screen_mounts() {
    let running = || Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None));
    let watch = BotComputerViewerRequest { start: false };
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(running());
    st.tab.on_computer_status(running());
    assert_eq!(st.tab.viewer_grants_requested, vec![watch]);
    st.tab.back_to_activity();
    st.tab.on_computer_status(running());
    assert_eq!(st.tab.viewer_grants_requested, vec![watch], "a hidden screen asks for nothing");
    st.tab.open_from_activity();
    assert_eq!(st.tab.viewer_grants_requested, vec![watch, watch]);
}

struct OverviewState {
    browser: BotBrowserTabState,
    computer: BotComputerTabState,
    opened_browser: usize,
}

fn overview_view(s: &OverviewState, _: &mut Cx<OverviewState>) -> El {
    let (p, t, _) = kit();
    let comp_cb: aiden_feature_bots_pages::ActionCallback<OverviewState, BotComputerTabAction> =
        Rc::new(|st: &mut OverviewState, action: BotComputerTabAction| match action {
            BotComputerTabAction::StartComputer => st.computer.start(),
            BotComputerTabAction::TakeOver | BotComputerTabAction::ScreenInput(_) => st.computer.on_screen_input(),
            BotComputerTabAction::GiveBack => {}
            BotComputerTabAction::FloatOverChat => st.computer.float_over_chat(),
            BotComputerTabAction::DockInPanel => st.computer.dock_in_panel(),
            BotComputerTabAction::CloseFloating => st.computer.close_floating(),
            BotComputerTabAction::ReconnectScreen => st.computer.reconnect_stream(),
        });
    if s.computer.active_tab == BotPanelTab::Computer {
        bot_computer_tab_view(&s.computer, comp_cb, marks(), &p, &t)
    } else {
        let browser_cb: aiden_feature_bots_pages::SimpleCallback<OverviewState> = Rc::new(|st: &mut OverviewState| {
            st.opened_browser += 1;
            st.browser.on_person_open_sign_in();
        });
        col()
            .children(
                s.browser
                    .browser_shown()
                    .then(|| bot_browser_overview_section("bot-1", &s.browser.bot_name, browser_cb, &p, &t)),
            )
            .child(computer_card(&s.computer, |st: &mut OverviewState| &mut st.computer))
    }
}

/// ts: with Browser and Computer both shown, Activity offers both cards and clicking Computer starts it
#[test]
fn with_browser_and_computer_both_shown_activity_offers_both_cards_and_clicking_computer_starts_it() {
    let mut browser = BotBrowserTabState::new("Planner", "bot-home-1", true, BotPanelTab::Activity);
    browser.on_browser_state(
        "bot-home-1",
        vec![BotBrowserTabInfo {
            id: "tab-1".to_owned(),
            workspace_id: "bot-home-1".to_owned(),
            url: "https://example.com/".to_owned(),
            title: "Example".to_owned(),
            agent_controlling: false,
            held_for_person: None,
        }],
        Some("tab-1".to_owned()),
    );
    // Browser revealed itself on the first tab; return to Activity to see the overview.
    browser.back_to_activity();
    let mut computer = BotComputerTabState::new("bot-1", "Planner", true, true, BotPanelTab::Activity);
    computer.on_computer_status(Some(make_computer(BotComputerRunState::Stopped, BotComputerController::Bot, None)));
    let mut h = mount_with(OverviewState { browser, computer, opened_browser: 0 }, overview_view);
    assert!(has_role_name(&h, "button", "Planner’s browser"));
    assert!(has_role_name(&h, "button", "Planner’s computer"));
    assert!(!all_text(&h).contains("Planner's computer is off"));

    h.click("bot-computer-card");
    h.settle();
    assert_eq!(h.state().computer.active_tab, BotPanelTab::Computer);
    assert_eq!(
        h.state().computer.viewer_grants_requested,
        vec![BotComputerViewerRequest { start: true }],
        "choosing Computer from Activity is the person switching to it"
    );
    assert!(all_text(&h).contains("Starting Planner's computer…"));
}

/// rust-only: Escape docks the floating screen and the hidden document pauses and re-grants the live screen
#[test]
fn escape_docks_the_floating_screen_and_a_hidden_document_pauses_then_re_grants_it() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)));
    let mut h = mount_with(st, view);
    assert!(h.state().tab.screen_active());
    assert_eq!(h.state().tab.viewer_grants_requested, vec![BotComputerViewerRequest { start: false }]);

    h.update(|s, _| s.tab.on_document_visible(false));
    h.settle();
    assert!(!h.state().tab.screen_active(), "hidden window pauses the screen");
    h.update(|s, _| s.tab.on_document_visible(true));
    h.settle();
    assert!(h.state().tab.screen_active());
    assert_eq!(
        h.state().tab.viewer_grants_requested,
        vec![BotComputerViewerRequest { start: false }, BotComputerViewerRequest { start: false }],
        "showing the window again asks for a fresh watch-only grant, never a start"
    );

    h.click("bot-computer-float-btn");
    h.settle();
    assert!(h.state().tab.floating);
    h.focus("bot-computer-dock");
    h.press("Escape");
    h.settle();
    assert!(!h.state().tab.floating);
    assert_eq!(h.state().tab.active_tab, BotPanelTab::Computer);
}

/// rust-only: screen input while the Bot drives takes over without clicking Take over, and Reconnect retries the stream
#[test]
fn screen_input_takes_over_from_the_bot_and_reconnect_retries_a_stopped_stream() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(
        BotComputerRunState::Running,
        BotComputerController::Bot,
        Some("Clicking Save"),
    )));
    let mut h = mount_with(st, view);
    assert!(has_role_name(&h, "button", "Take over"));
    h.update(|s, _| s.tab.on_stream_error("gone"));
    h.settle();
    assert!(all_text(&h).contains("Planner's computer's screen stopped updating."));
    assert!(has_role_name(&h, "button", "Reconnect"));
    let grants = h.state().tab.viewer_grants_requested.len();
    h.click("bot-computer-reconnect");
    h.settle();
    assert_eq!(h.state().tab.viewer_grants_requested.len(), grants + 1, "reconnect asks for a fresh watch-only grant");
    assert!(!all_text(&h).contains("stopped updating"));

    // The first press anywhere on the screen takes over from the Bot, like the React screen's first input.
    let screen = h.by_key("bot-computer-screen-aiden-bot-0123456789abcdef").expect("screen");
    let (x, y) = screen.center();
    h.rt.pointer_down(x, y);
    h.rt.pointer_up(x, y);
    h.settle();
    assert!(has_role_name(&h, "button", "Give back"));
    assert!(all_text(&h).contains("You're using Planner's computer"));
}

/// rust-only: every state a computer can be in says what it is, in the tab and while it floats
#[test]
fn every_computer_state_says_what_it_is() {
    for (state, line, start) in [
        (BotComputerRunState::WaitingForSlot, "Waiting for another Bot's computer", false),
        (BotComputerRunState::Starting, "Starting Planner's computer…", false),
        (BotComputerRunState::Stopping, "Stopping Planner's computer…", false),
        (BotComputerRunState::Stopped, "It starts when Planner needs it, or when you start it here.", true),
        (BotComputerRunState::Stale, "Planner's computer didn't finish being made", false),
    ] {
        for floating in [false, true] {
            let mut st = make_state(true, true, BotPanelTab::Computer);
            st.tab.on_computer_status(Some(make_computer(state, BotComputerController::Bot, None)));
            if floating {
                st.tab.float_over_chat();
            }
            let h = mount_with(st, view);
            assert!(all_text(&h).contains(line), "{state:?}, floating {floating}: {}", all_text(&h));
            assert_eq!(has_role_name(&h, "button", "Start"), start, "{state:?}");
            assert_eq!(has_role_name(&h, "button", "Dock in this tab"), floating);
            assert!(h.state().tab.viewer_grants_requested.is_empty(), "showing a state starts nothing");
        }
    }
}

/// rust-only: a computer that started after all shows its screen, not the old failure
#[test]
fn a_computer_that_started_after_a_failed_start_shows_its_screen() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Stopped, BotComputerController::Bot, None)));
    st.tab.start();
    st.tab.fail_start("Not enough free memory.");
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Bot, None)));
    let h = mount_with(st, view);
    assert!(has_role_name(&h, "button", "Take over"));
    assert!(!all_text(&h).contains("Not enough free memory."));
}

/// main: on the shared computer the Activity card names that computer and says when the Bot is waiting its turn
#[test]
fn on_the_shared_computer_the_activity_card_names_that_computer_and_says_when_the_bot_is_waiting_its_turn() {
    let mut st = make_state(true, true, BotPanelTab::Activity);
    st.tab.on_computer_status(Some(shared_computer(None, None, None)));
    let mut h = mount_with(st, view);
    assert!(has_role_name(&h, "button", "Shared computer"), "other Bots use it too: {}", all_text(&h));
    assert!(all_text(&h).contains("Running"), "{}", all_text(&h));

    h.update(|s, _| {
        s.tab.on_computer_status(Some(shared_computer(Some("bot-2"), Some(1), Some("Ben is using Chromium"))))
    });
    h.settle();
    assert!(all_text(&h).contains("Waiting its turn (#1)"), "{}", all_text(&h));
    assert!(!all_text(&h).contains("Ben is using Chromium"), "another Bot's activity is not this Bot's");
}

/// main: a shared computer shows its name badge and a live queue banner when another Bot holds it
#[test]
fn a_shared_computer_shows_its_name_badge_and_a_live_queue_banner_when_another_bot_holds_it() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.bot_names =
        [("bot-1", "Planner"), ("bot-2", "Researcher")].map(|(id, name)| (id.to_owned(), name.to_owned())).into();
    st.tab.on_computer_status(Some(shared_computer(Some("bot-2"), Some(1), None)));
    let mut h = mount_with(st, view);
    assert_eq!(subtree_text(&h, "bot-computer-name"), "Shared computer");
    assert_eq!(subtree_text(&h, "bot-computer-queue"), "Waiting for Researcher on Shared computer (queue #1)");
    assert_eq!(subtree_text(&h, "bot-computer-read-only"), "Researcher is using it · Click or type to take over");
    assert!(has_role_name(
        &h,
        "application",
        "Shared computer screen. Researcher is using it; click or type here to take over."
    ));

    for (active, place, message) in [
        (Some("bot-9"), Some(2), "Waiting for another Bot on Shared computer (queue #2)"),
        (None, Some(1), "Queued on Shared computer (#1)"),
        (Some("bot-2"), None, "Researcher is using Shared computer"),
        (Some("bot-1"), None, ""),
    ] {
        h.update(|s, _| s.tab.on_computer_status(Some(shared_computer(active, place, None))));
        h.settle();
        assert_eq!(subtree_text(&h, "bot-computer-queue"), message);
    }

    h.update(|s, _| {
        s.tab.on_computer_status(Some(BotComputerStatus {
            controller: BotComputerController::Person,
            ..shared_computer(None, None, None)
        }))
    });
    h.settle();
    assert!(all_text(&h).contains("You're using Shared computer"));
    assert_eq!(subtree_text(&h, "bot-computer-queue"), "");
}

/// rust-only: what the person does on the screen reaches the computer as main's stream client sends it
/// (`use-device-stream.ts`, `use-device-screen-wheel.ts`): points across the picture, keys with what is
/// held, and a wheel the DOM's way round. Tab and Command shortcuts stay with Aiden.
#[test]
fn clicks_keys_and_wheel_on_the_screen_are_handed_over() {
    let mut st = make_state(true, true, BotPanelTab::Computer);
    st.tab.on_computer_status(Some(make_computer(BotComputerRunState::Running, BotComputerController::Person, None)));
    let mut h = mount_with(st, view);
    let key = format!("bot-computer-screen-{VM}");
    let screen = h.by_key(&key).expect("screen");
    assert!((screen.info.rect[2] / screen.info.rect[3] - 1.6).abs() < 0.02, "1440 by 900 until a frame says otherwise");
    let (x, y) = screen.center();
    h.rt.pointer_down(x, y);
    h.rt.pointer_up(x, y);
    h.settle();
    let sent = h.state().inputs.clone();
    assert!(
        matches!(
            sent.as_slice(),
            [
                BotComputerInput::Pointer { phase: "begin", x, y },
                ..,
                BotComputerInput::Pointer { phase: "end", .. }
            ] if (x - 0.5).abs() < 0.01 && (y - 0.5).abs() < 0.01
        ),
        "{sent:?}"
    );

    h.update(|s, _| s.inputs.clear());
    h.rt.wheel_event(rune::WheelEvent::new(0.0, -30.0).at(x, y));
    h.settle();
    let sent = h.state().inputs.clone();
    assert!(
        matches!(sent.as_slice(), [BotComputerInput::Wheel { x, dy, .. }] if *dy > 0.0 && (x - 0.5).abs() < 0.01),
        "{sent:?}"
    );

    h.update(|s, _| s.inputs.clear());
    h.focus(&key);
    for press in ["Escape", "ctrl+c", "cmd+c", "Tab"] {
        h.press(press);
    }
    h.settle();
    let key = |code: &str, ctrl| BotComputerInput::Key { code: code.to_owned(), ctrl, alt: false, shift: false };
    assert_eq!(h.state().inputs, [key("Escape", false), key("text:c", true)]);
}
