//! port-of: renderer/main/bots/bot-health-section.test.tsx

use aiden_feature_bots_pages::health_section::{
    BotHealthCheckResult, BotHealthCheckStatus, BotHealthReport, BotHealthStatus, bot_health_group,
};
use rune::{Cx, El};

use super::{all_text, kit, mount_with, states};

fn sample_report() -> BotHealthReport {
    BotHealthReport {
        bot_id: "bot-1".to_owned(),
        checked_at: 1_793_109_900_000,
        trigger: "pre_fire".to_owned(),
        results: vec![
            BotHealthCheckResult {
                id: "bot_state".to_owned(),
                status: BotHealthCheckStatus::Ok,
                label: "Bot".to_owned(),
            },
            BotHealthCheckResult {
                id: "model".to_owned(),
                status: BotHealthCheckStatus::Repaired,
                label: "AI model".to_owned(),
            },
            BotHealthCheckResult {
                id: "provider_auth".to_owned(),
                status: BotHealthCheckStatus::Ok,
                label: "Sign-in".to_owned(),
            },
            BotHealthCheckResult {
                id: "connections".to_owned(),
                status: BotHealthCheckStatus::NeedsYou,
                label: "Gmail needs reconnecting".to_owned(),
            },
            BotHealthCheckResult {
                id: "computer".to_owned(),
                status: BotHealthCheckStatus::Skipped,
                label: "Bot computer".to_owned(),
            },
        ],
    }
}

struct State {
    report: Option<BotHealthReport>,
    status: Option<BotHealthStatus>,
    checking: bool,
    calls: usize,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_health_group(s.report.as_ref(), s.status, s.checking, |st: &mut State, _tx| st.calls += 1, &p, &t)
}

/// ts: lists the last check's results with plain labels
#[test]
fn lists_the_last_checks_results_with_plain_labels() {
    let h = mount_with(State { report: Some(sample_report()), status: None, checking: false, calls: 0 }, view);
    let txt = all_text(&h);
    assert!(txt.contains("Gmail needs reconnecting"), "got: {txt}");
    assert!(txt.contains("Needs you"), "got: {txt}");
    assert!(txt.contains("Sign-in"), "got: {txt}");
    assert!(!txt.contains("Bot computer"), "a Bot without a computer does not list one; got: {txt}");
}

/// ts: a repaired check reads as fixed, not as a problem
#[test]
fn a_repaired_check_reads_as_fixed_not_as_a_problem() {
    let h = mount_with(State { report: Some(sample_report()), status: None, checking: false, calls: 0 }, view);
    let txt = all_text(&h);
    assert!(txt.contains("Fixed"), "got: {txt}");
    assert_eq!(txt.matches("Needs you").count(), 1, "only the connection needs the person; got: {txt}");
}

/// ts: Check now calls back once and shows the checking state
#[test]
fn check_now_calls_back_once_and_shows_the_checking_state() {
    let mut h = mount_with(State { report: None, status: None, checking: false, calls: 0 }, view);
    assert!(all_text(&h).contains("Not checked yet"));
    h.click("bot-health-check-btn");
    h.settle();
    assert_eq!(h.state().calls, 1);

    h.update(|s, _| s.checking = true);
    h.settle();
    let txt = all_text(&h);
    assert!(txt.contains("Checking"), "got: {txt}");
    assert!(states(&h, "button", "Checking…").iter().any(|s| s == "disabled"));
}

/// ts: the one status reads Needs you when something waits on the person
#[test]
fn the_one_status_reads_needs_you_when_something_waits_on_the_person() {
    let h = mount_with(
        State { report: Some(sample_report()), status: Some(BotHealthStatus::NeedsYou), checking: false, calls: 0 },
        view,
    );
    let txt = all_text(&h);
    assert!(txt.contains("Status"), "got: {txt}");
    assert_eq!(txt.matches("Needs you").count(), 2, "the status and the connection; got: {txt}");
}
