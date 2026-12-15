//! port-of: renderer/main/bots/bot-chat-pause.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::chat_header::{BotChatHeaderState, BotHeaderAction, bot_chat_actions};
use aiden_feature_bots_pages::chat_pause::{
    BotChatPauseAction, BotChatPauseState, BotSessionState, bot_chat_pause_slot, bot_routines_skipped_card,
};
use aiden_feature_bots_pages::turns::BotSkippedRoutineEntry;
use rune::{Cx, El, col};

use super::{all_text, has_role_name, kit, mount_with, states};

struct PauseHarness {
    pause: BotChatPauseState,
    header: BotChatHeaderState,
    skipped: Vec<BotSkippedRoutineEntry>,
    unpause_calls: usize,
    pause_calls: usize,
    resume_calls: usize,
    run_calls: Vec<String>,
    fail_first_run: bool,
}

fn view(s: &PauseHarness, _: &mut Cx<PauseHarness>) -> El {
    let (p, t, _) = kit();
    let pause_el = bot_chat_pause_slot(
        &s.pause,
        Rc::new(|st: &mut PauseHarness, action: BotChatPauseAction| match action {
            BotChatPauseAction::Unpause => {
                if st.pause.try_begin_unpause() {
                    st.unpause_calls += 1;
                }
            }
            BotChatPauseAction::ResumeInterrupted => {
                st.resume_calls += 1;
                st.pause.session_state = BotSessionState::Running { submission_id: "s1".to_owned() };
            }
            BotChatPauseAction::DismissInterrupted => {
                st.pause.session_state = BotSessionState::Idle;
            }
            BotChatPauseAction::RunSkippedRoutine { routine_id } => {
                if st.pause.begin_run_skipped(&routine_id) {
                    st.run_calls.push(routine_id.clone());
                    if st.fail_first_run {
                        st.fail_first_run = false;
                        st.pause.finish_run_skipped(&routine_id, false);
                    } else {
                        st.pause.finish_run_skipped(&routine_id, true);
                    }
                }
            }
        }),
        &p,
        &t,
    );
    let header_el = bot_chat_actions(
        &s.header,
        Rc::new(|st: &mut PauseHarness, open: bool| if open { st.header.open_menu() } else { st.header.close_menu() }),
        Rc::new(|_st: &mut PauseHarness, _k, _tx: &mut rune::Tx| {}),
        Rc::new(|st: &mut PauseHarness, action: BotHeaderAction| {
            st.header.close_menu();
            match action {
                BotHeaderAction::Pause => st.pause_calls += 1,
                BotHeaderAction::Unpause => st.unpause_calls += 1,
                _ => {}
            }
        }),
        &p,
        &t,
    );
    let mut root = col().child(header_el).child(pause_el);
    if !s.skipped.is_empty() {
        root = root.child(bot_routines_skipped_card(
            &s.skipped,
            &s.pause,
            Rc::new(|st: &mut PauseHarness, action: BotChatPauseAction| {
                if let BotChatPauseAction::RunSkippedRoutine { routine_id } = action
                    && st.pause.begin_run_skipped(&routine_id)
                {
                    st.run_calls.push(routine_id.clone());
                    if st.fail_first_run {
                        st.fail_first_run = false;
                        st.pause.finish_run_skipped(&routine_id, false);
                    } else {
                        st.pause.finish_run_skipped(&routine_id, true);
                    }
                }
            }),
            &p,
            &t,
        ));
    }
    root
}

fn base_state(session_state: BotSessionState) -> PauseHarness {
    let paused = session_state.is_paused();
    PauseHarness {
        pause: BotChatPauseState { bot_name: "Planner".to_owned(), session_state, ..Default::default() },
        header: BotChatHeaderState {
            bot_id: "bot-1".to_owned(),
            bot_name: "Planner".to_owned(),
            paused,
            ..Default::default()
        },
        skipped: Vec::new(),
        unpause_calls: 0,
        pause_calls: 0,
        resume_calls: 0,
        run_calls: Vec::new(),
        fail_first_run: false,
    }
}

/// ts: a paused Bot's composer says so and won't send; Resume sends one unpause however often it is clicked
#[test]
fn a_paused_bots_composer_says_so_and_wont_send_resume_sends_one_unpause_however_often_it_is_clicked() {
    let mut h =
        mount_with(base_state(BotSessionState::Paused { since: 1_000, by: "mac".to_owned(), interrupted: None }), view);
    assert!(has_role_name(&h, "group", "Planner is paused."));
    assert!(h.state().pause.blocks_composer_send());
    assert!(all_text(&h).contains("Planner is paused."));

    // Clicking Resume repeatedly while in flight sends only one unpause.
    h.click("bot-pause-resume");
    h.click("bot-pause-resume");
    h.settle();
    assert_eq!(h.state().unpause_calls, 1);
    h.click("bot-pause-resume");
    assert_eq!(h.state().unpause_calls, 1);

    h.update(|s, _| s.pause.finish_unpause(BotSessionState::Idle));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner is paused."));
    assert!(!h.state().pause.blocks_composer_send());
}

/// ts: a reply cut short by the pause shows the interrupted card once the pause is lifted
#[test]
fn a_reply_cut_short_by_the_pause_shows_the_interrupted_card_once_the_pause_is_lifted() {
    let mut h = mount_with(
        base_state(BotSessionState::Paused { since: 1_000, by: "mac".to_owned(), interrupted: Some("s1".to_owned()) }),
        view,
    );
    assert!(has_role_name(&h, "group", "Planner is paused."));
    assert!(!has_role_name(&h, "group", "Planner was interrupted"));

    h.click("bot-pause-resume");
    h.settle();
    assert_eq!(h.state().unpause_calls, 1);

    h.update(|s, _| {
        s.pause.finish_unpause(BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None });
    });
    h.settle();
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(!has_role_name(&h, "group", "Planner is paused."));
    assert_eq!(h.state().resume_calls, 0);

    h.click("bot-interrupted-resume");
    h.settle();
    assert_eq!(h.state().resume_calls, 1);
}

/// ts: the chat's ••• menu pauses a running Bot and offers Resume Bot once it is paused
#[test]
fn the_chats_more_menu_pauses_a_running_bot_and_offers_resume_bot_once_it_is_paused() {
    let mut h = mount_with(base_state(BotSessionState::Running { submission_id: "s1".to_owned() }), view);
    h.click("bot-more-trigger");
    h.settle();
    assert!(has_role_name(&h, "menuitem", "Pause Bot"));
    h.click("bot-menu-item-1");
    h.settle();
    assert_eq!(h.state().pause_calls, 1);

    h.update(|s, _| {
        s.pause.session_state =
            BotSessionState::Paused { since: 1_000, by: "mac".to_owned(), interrupted: Some("s1".to_owned()) };
    });
    h.update(|s, _| s.header.paused = true);
    h.settle();
    assert!(has_role_name(&h, "group", "Planner is paused."));

    h.click("bot-more-trigger");
    h.settle();
    assert!(has_role_name(&h, "menuitem", "Resume Bot"));
    h.click("bot-menu-item-1");
    h.settle();
    assert_eq!(h.state().unpause_calls, 1);
}

/// ts: routines skipped while paused are listed, and Run now runs that one routine once
#[test]
fn routines_skipped_while_paused_are_listed_and_run_now_runs_that_one_routine_once() {
    let mut st = base_state(BotSessionState::Idle);
    st.fail_first_run = true;
    st.skipped = vec![
        BotSkippedRoutineEntry { routine_id: "r-brief".to_owned(), name: "Morning brief".to_owned(), count: 3 },
        BotSkippedRoutineEntry { routine_id: "r-inbox".to_owned(), name: "Inbox sweep".to_owned(), count: 1 },
    ];
    let mut h = mount_with(st, view);
    assert!(has_role_name(&h, "group", "2 routines skipped while paused"));
    let txt = all_text(&h);
    assert!(txt.contains("Skipped while paused (3 times): Morning brief"), "got: {txt}");
    assert!(txt.contains("Skipped while paused (once): Inbox sweep"), "got: {txt}");
    assert!(has_role_name(&h, "button", "Run now: Morning brief"));

    // First run fails -> Run now stays available.
    h.click("skipped-run-r-brief");
    h.settle();
    assert_eq!(h.state().run_calls, vec!["r-brief"]);
    assert!(!states(&h, "button", "Run now: Morning brief").iter().any(|s| s == "disabled"));

    // Second run succeeds -> replaced with "Started: Morning brief"; other routine untouched.
    h.click("skipped-run-r-brief");
    h.settle();
    assert!(all_text(&h).contains("Started: Morning brief"));
    assert!(!has_role_name(&h, "button", "Run now: Morning brief"));
    assert!(has_role_name(&h, "button", "Run now: Inbox sweep"));
    assert_eq!(h.state().run_calls, vec!["r-brief", "r-brief"]);
}
