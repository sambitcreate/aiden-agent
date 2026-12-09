//! port-of: renderer/components/goal-bar.test.tsx

use aiden_feature_composer::{goal_bar_el, goal_proposal_card_el};
use aiden_goals::{GoalBarAction, GoalCause, GoalProposalView, GoalSource, GoalStatus, GoalView, optimistic_goal};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

fn active() -> GoalView {
    GoalView {
        id: "goal-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        objective: "Make the test suite pass".to_owned(),
        status: GoalStatus::Active,
        rounds: 3,
        max_rounds: 50,
        stalls: 0,
        reason: None,
        cause: None,
        source: GoalSource::Slash,
        set_at: 1,
        updated_at: 2,
        revision: 5,
        check: None,
        window_wanted: None,
    }
}

struct BarState {
    goal: GoalView,
    pending: Option<GoalBarAction>,
    clicked: Vec<GoalBarAction>,
}

fn render_bar_view(state: &BarState, _cx: &mut Cx<BarState>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    goal_bar_el(&state.goal, state.pending, |s: &mut BarState, action| s.clicked.push(action), false, &p, &t)
}

fn mount_bar(goal: GoalView, pending: Option<GoalBarAction>) -> Harness<BarState> {
    let mut h = Harness::mount(BarState { goal, pending, clicked: Vec::new() }, render_bar_view, (720.0, 200.0), false);
    h.settle();
    h
}

struct ProposalState {
    proposal: GoalProposalView,
    pending: bool,
    started: usize,
    dismissed: usize,
}

fn render_proposal_view(state: &ProposalState, _cx: &mut Cx<ProposalState>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    goal_proposal_card_el(
        &state.proposal,
        state.pending,
        |s: &mut ProposalState| s.started += 1,
        |s: &mut ProposalState| s.dismissed += 1,
        false,
        &p,
        &t,
    )
}

fn mount_proposal(proposal: GoalProposalView, pending: bool) -> Harness<ProposalState> {
    let mut h = Harness::mount(
        ProposalState { proposal, pending, started: 0, dismissed: 0 },
        render_proposal_view,
        (720.0, 200.0),
        false,
    );
    h.settle();
    h
}

/// ts: an active goal says which round it is on and offers Pause and Clear
#[test]
fn active_goal_says_round_and_offers_pause_and_clear() {
    let h = mount_bar(active(), None);
    let group = h.by_role("group", "Goal: Make the test suite pass").expect("named group");
    let text = super::subtree_texts(&h, group.key()).join(" ");
    assert!(text.contains("Working · round 3 of 50"));
    assert!(text.contains("Make the test suite pass"));
    assert_eq!(super::button_names(&h, group.key()), vec!["Pause", "Clear"]);
}

/// ts: the person's pause offers Resume; a pause the loop chose offers Keep going and says why
#[test]
fn person_pause_offers_resume_loop_pause_offers_keep_going() {
    let paused = mount_bar(
        GoalView {
            status: GoalStatus::Paused,
            cause: Some(GoalCause::Person),
            reason: Some("Paused".to_owned()),
            ..active()
        },
        None,
    );
    let text = super::subtree_texts(&paused, "goal-bar").join(" ");
    assert!(text.starts_with("Paused"));
    assert_eq!(super::button_names(&paused, "goal-bar"), vec!["Resume", "Clear"]);

    let limit = mount_bar(
        GoalView {
            status: GoalStatus::Paused,
            rounds: 50,
            cause: Some(GoalCause::RoundLimit),
            reason: Some("Reached the limit of 50 rounds".to_owned()),
            ..active()
        },
        None,
    );
    let limit_text = super::subtree_texts(&limit, "goal-bar").join(" ");
    assert!(limit_text.contains("Reached the limit of 50 rounds"));
    assert_eq!(super::button_names(&limit, "goal-bar"), vec!["Keep going", "Clear"]);
}

/// ts: Needs you shows the reviewer's reason with Keep going; Done can only be cleared
#[test]
fn needs_you_shows_reason_with_keep_going_done_only_clear() {
    let needs = mount_bar(
        GoalView {
            status: GoalStatus::NeedsYou,
            cause: Some(GoalCause::Blocked),
            reason: Some("Needs an API key for the staging server".to_owned()),
            ..active()
        },
        None,
    );
    let text = super::subtree_texts(&needs, "goal-bar").join(" ");
    assert!(text.contains("Needs you"));
    assert!(text.contains("Needs an API key for the staging server"));
    assert_eq!(super::button_names(&needs, "goal-bar"), vec!["Keep going", "Clear"]);

    let done = mount_bar(
        GoalView {
            status: GoalStatus::Done,
            cause: Some(GoalCause::Done),
            reason: Some("All 214 tests pass".to_owned()),
            ..active()
        },
        None,
    );
    let done_text = super::subtree_texts(&done, "goal-bar").join(" ");
    assert!(done_text.contains("Done"));
    assert!(done_text.contains("All 214 tests pass"));
    assert_eq!(super::button_names(&done, "goal-bar"), vec!["Clear"]);
}

/// ts: every action is a real, keyboard-reachable button, and a pending one waits
#[test]
fn every_action_is_real_button_and_pending_disables_all() {
    for g in [active(), GoalView { status: GoalStatus::NeedsYou, reason: Some("Blocked".to_owned()), ..active() }] {
        let h = mount_bar(g, None);
        for btn in h.all_by_role("button") {
            let name = btn.info.label.clone().unwrap_or_default();
            assert!(!super::states(&h, "button", &name).contains(&"disabled".to_owned()));
        }
    }
    let pending = mount_bar(active(), Some(GoalBarAction::Pause));
    assert!(super::states(&pending, "button", "Pause").contains(&"disabled".to_owned()));
    assert!(super::states(&pending, "button", "Clear").contains(&"disabled".to_owned()));

    let shown = mount_bar(
        GoalView { status: GoalStatus::Paused, cause: Some(GoalCause::Person), ..active() },
        Some(GoalBarAction::Pause),
    );
    assert!(super::states(&shown, "button", "Resume").contains(&"disabled".to_owned()));
    assert!(super::states(&shown, "button", "Clear").contains(&"disabled".to_owned()));
}

/// ts: a tap shows its result at once: pause, Keep going from round 1, and clear
#[test]
fn tap_shows_optimistic_result_at_once() {
    let a = active();
    let paused = optimistic_goal(&a, GoalBarAction::Pause, 10).expect("paused");
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(paused.cause, Some(GoalCause::Person));

    let stalled = GoalView {
        status: GoalStatus::Paused,
        rounds: 17,
        stalls: 3,
        cause: Some(GoalCause::Stalled),
        reason: Some("Not making progress".to_owned()),
        ..a.clone()
    };
    let resumed = optimistic_goal(&stalled, GoalBarAction::KeepGoing, 10).expect("resumed");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.rounds, 1);
    assert_eq!(resumed.stalls, 0);
    assert_eq!(resumed.reason, None);
    assert_eq!(resumed.cause, None);

    assert_eq!(optimistic_goal(&a, GoalBarAction::Clear, 10), None);
    assert_eq!(optimistic_goal(&stalled, GoalBarAction::Pause, 10), Some(stalled));
}

/// ts: after a round off screen needed the window, Needs you and Aiden's pause offer Continue here; the person's pause and a working goal don't
#[test]
fn window_wanted_offers_continue_here_for_needs_you_and_loop_pause_only() {
    let needs = mount_bar(
        GoalView {
            status: GoalStatus::NeedsYou,
            cause: Some(GoalCause::Blocked),
            reason: Some("It needs the browser".to_owned()),
            window_wanted: Some(true),
            ..active()
        },
        None,
    );
    let text = super::subtree_texts(&needs, "goal-bar").join(" ");
    assert!(text.contains("Needs you"));
    assert!(text.contains("Open this chat to let Aiden use the browser or Computer Use"));
    assert_eq!(super::button_names(&needs, "goal-bar"), vec!["Continue here", "Clear"]);

    let stalled = mount_bar(
        GoalView {
            status: GoalStatus::Paused,
            cause: Some(GoalCause::Stalled),
            reason: Some("Not making progress".to_owned()),
            window_wanted: Some(true),
            ..active()
        },
        None,
    );
    assert_eq!(super::button_names(&stalled, "goal-bar"), vec!["Continue here", "Clear"]);

    let person_paused = mount_bar(
        GoalView { status: GoalStatus::Paused, cause: Some(GoalCause::Person), window_wanted: Some(true), ..active() },
        None,
    );
    assert_eq!(super::button_names(&person_paused, "goal-bar"), vec!["Resume", "Clear"]);

    let working = mount_bar(GoalView { window_wanted: Some(true), ..active() }, None);
    assert_eq!(super::button_names(&working, "goal-bar"), vec!["Pause", "Clear"]);

    assert_eq!(
        optimistic_goal(
            &GoalView { status: GoalStatus::NeedsYou, window_wanted: Some(true), ..active() },
            GoalBarAction::ContinueHere,
            9
        )
        .expect("opt")
        .status,
        GoalStatus::Active
    );
}

/// ts: a suggested goal shows its objective with Start and Not now, and both wait out a tap on its way
#[test]
fn suggested_goal_shows_objective_with_start_and_not_now_and_waits_when_pending() {
    let proposal =
        GoalProposalView { chat_id: "chat-1".to_owned(), objective: "Finish the migration".to_owned(), proposed_at: 1 };
    let h = mount_proposal(proposal.clone(), false);
    let group = h.by_role("group", "Suggested goal: Finish the migration").expect("group");
    let text = super::subtree_texts(&h, group.key()).join(" ");
    assert!(text.contains("Keep going until:"));
    assert!(text.contains("Finish the migration"));
    assert_eq!(super::button_names(&h, group.key()), vec!["Start", "Not now"]);

    let pending = mount_proposal(proposal, true);
    assert!(super::states(&pending, "button", "Start").contains(&"disabled".to_owned()));
    assert!(super::states(&pending, "button", "Not now").contains(&"disabled".to_owned()));
}
