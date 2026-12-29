//! port-of: renderer/main/bots/bot-activity-recap.test.tsx

use aiden_feature_bots_pages::activity_recap::{
    BotActivityRecapProps, BotActivityRecapState, WorkDetailsMode, bot_activity_recap,
};
use aiden_feature_bots_pages::activity_steps::{BotRecapStep, BotRecapStepStatus, BotToolPhase};
use aiden_feature_bots_pages::transcript_rows::BotChatActivityLevel;
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, states};

fn ok(id: &str, kind: BotToolPhase, label: &str, detail: Option<&str>, app: Option<&str>) -> BotRecapStep {
    BotRecapStep {
        id: id.to_owned(),
        kind,
        label: label.to_owned(),
        detail: detail.map(str::to_owned),
        app: app.map(str::to_owned),
        status: BotRecapStepStatus::Ok,
        count: None,
    }
}

fn sample_turn() -> Vec<BotRecapStep> {
    vec![
        ok("1", BotToolPhase::Reading, "Read 1 file", Some("a.md"), None),
        ok("2", BotToolPhase::Reading, "Read 1 file", Some("b.md"), None),
        ok("3", BotToolPhase::Searching, "Searched the web", Some("lisbon trains"), None),
        ok("4", BotToolPhase::App, "Used Notion", None, Some("Notion")),
    ]
}

struct State {
    steps: Vec<BotRecapStep>,
    duration_ms: u64,
    live: bool,
    level: BotChatActivityLevel,
    mode: WorkDetailsMode,
    retain_details: bool,
    recap_state: BotActivityRecapState,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    let props = BotActivityRecapProps {
        steps: &s.steps,
        duration_ms: s.duration_ms,
        live: s.live,
        level: s.level,
        mode: s.mode,
        retain_details: s.retain_details,
        moves: true,
    };
    bot_activity_recap(&props, &s.recap_state, |st: &mut State, next| st.recap_state.choice = Some(next), &p, &t)
}

fn step_texts(s: &State) -> Vec<String> {
    let props = BotActivityRecapProps {
        steps: &s.steps,
        duration_ms: s.duration_ms,
        live: s.live,
        level: s.level,
        mode: s.mode,
        retain_details: s.retain_details,
        moves: true,
    };
    props
        .visible_steps(&s.recap_state)
        .iter()
        .map(|step| {
            let line = aiden_feature_bots_pages::activity_steps::bot_step_line(step);
            match line.detail {
                Some(d) => format!("{} · {d}", line.text),
                None => line.text,
            }
        })
        .collect()
}

/// ts: a finished recap is one closed line that opens to its merged steps
#[test]
fn a_finished_recap_is_one_closed_line_that_opens_to_its_merged_steps() {
    let mut h = mount_with(
        State {
            steps: sample_turn(),
            duration_ms: 18_000,
            live: false,
            level: BotChatActivityLevel::Summary,
            mode: WorkDetailsMode::Standard,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    let label = "Worked for 18s · read 2 files, searched the web, used Notion";
    assert!(has_role_name(&h, "button", label));
    assert!(!states(&h, "button", label).iter().any(|s| s == "expanded"));

    h.click("bot-recap-toggle");
    h.settle();
    assert!(has_role_name(&h, "list", "Steps"));
    assert_eq!(step_texts(h.state()), vec!["Read 2 files", "Searched the web · lisbon trains", "Used Notion"]);
}

/// ts: Detailed opens while live with the last three steps, and folds itself when the reply lands
#[test]
fn detailed_opens_while_live_with_the_last_three_steps_and_folds_itself_when_the_reply_lands() {
    let mut live = sample_turn();
    live.push(BotRecapStep {
        id: "5".to_owned(),
        kind: BotToolPhase::Editing,
        label: "Edited 1 file".to_owned(),
        detail: Some("plan.md".to_owned()),
        app: None,
        status: BotRecapStepStatus::Running,
        count: None,
    });
    let mut h = mount_with(
        State {
            steps: live.clone(),
            duration_ms: 0,
            live: true,
            level: BotChatActivityLevel::Detailed,
            mode: WorkDetailsMode::Standard,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(has_role_name(&h, "list", "Steps"));
    assert_eq!(
        step_texts(h.state()),
        vec!["Searched the web · lisbon trains", "Used Notion", "Editing files · plan.md"]
    );

    let done: Vec<_> = live
        .into_iter()
        .map(|mut s| {
            s.status = BotRecapStepStatus::Ok;
            s
        })
        .collect();
    h.update(|s, _| s.steps = done);
    h.update(|s, _| s.duration_ms = 9_000);
    h.update(|s, _| s.live = false);
    h.settle();
    assert!(!has_role_name(&h, "list", "Steps"));
}

/// ts: a manual close or open during the run sticks after the reply lands
#[test]
fn a_manual_close_or_open_during_the_run_sticks_after_the_reply_lands() {
    let mut h = mount_with(
        State {
            steps: sample_turn(),
            duration_ms: 0,
            live: true,
            level: BotChatActivityLevel::Detailed,
            mode: WorkDetailsMode::Standard,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(has_role_name(&h, "list", "Steps"));
    h.click("bot-recap-toggle");
    h.settle();
    assert!(!has_role_name(&h, "list", "Steps"));

    h.click("bot-recap-toggle");
    h.update(|s, _| s.duration_ms = 4_000);
    h.update(|s, _| s.live = false);
    h.settle();
    assert!(has_role_name(&h, "list", "Steps"));
}

/// ts: a failed step is a red issue and a refused one is amber Blocked, never alike
#[test]
fn a_failed_step_is_a_red_issue_and_a_refused_one_is_amber_blocked_never_alike() {
    let mut h = mount_with(
        State {
            steps: vec![
                ok("1", BotToolPhase::Reading, "Read 1 file", None, None),
                BotRecapStep {
                    id: "2".to_owned(),
                    kind: BotToolPhase::Command,
                    label: "Ran a command".to_owned(),
                    detail: None,
                    app: None,
                    status: BotRecapStepStatus::Failed,
                    count: None,
                },
                BotRecapStep {
                    id: "3".to_owned(),
                    kind: BotToolPhase::Searching,
                    label: "Searched the web".to_owned(),
                    detail: None,
                    app: None,
                    status: BotRecapStepStatus::Blocked,
                    count: None,
                },
            ],
            duration_ms: 5_000,
            live: false,
            level: BotChatActivityLevel::Summary,
            mode: WorkDetailsMode::Standard,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(has_role_name(&h, "button", "Worked for 5s · read 1 file · 1 issue · 1 blocked"));
    h.click("bot-recap-toggle");
    h.settle();
    let txt = all_text(&h);
    assert!(txt.contains("Couldn’t run a command"), "got: {txt}");
    assert!(txt.contains("Blocked: search the web"), "got: {txt}");
}

/// ts: a step the person stopped is a neutral line, never an issue or a block, and reads fine without a detail
#[test]
fn a_step_the_person_stopped_is_a_neutral_line_never_an_issue_or_a_block_and_reads_fine_without_a_detail() {
    let mut h = mount_with(
        State {
            steps: vec![
                ok("1", BotToolPhase::Reading, "Read 1 file", None, None),
                BotRecapStep {
                    id: "2".to_owned(),
                    kind: BotToolPhase::Command,
                    label: "Ran a command".to_owned(),
                    detail: None,
                    app: None,
                    status: BotRecapStepStatus::Stopped,
                    count: None,
                },
            ],
            duration_ms: 7_000,
            live: false,
            level: BotChatActivityLevel::Summary,
            mode: WorkDetailsMode::Standard,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(has_role_name(&h, "button", "Worked for 7s · read 1 file"));
    h.click("bot-recap-toggle");
    h.settle();
    assert_eq!(step_texts(h.state()), vec!["Read 1 file", "Stopped: run a command"]);
    let txt = all_text(&h);
    assert!(!txt.contains("issue"));
    assert!(!txt.contains("Couldn’t"));
    assert!(!txt.to_ascii_lowercase().contains("blocked"));
}

/// ts: next-message timing retains completed Detailed work without a live label, then folds
#[test]
fn next_message_timing_retains_completed_detailed_work_without_a_live_label_then_folds() {
    let mut h = mount_with(
        State {
            steps: sample_turn(),
            duration_ms: 18_000,
            live: false,
            level: BotChatActivityLevel::Detailed,
            mode: WorkDetailsMode::Standard,
            retain_details: true,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(has_role_name(&h, "list", "Steps"));
    assert!(!all_text(&h).contains("Working"));

    h.update(|s, _| s.retain_details = false);
    h.settle();
    assert!(!has_role_name(&h, "list", "Steps"));
}

/// ts: global detail modes respect Bot Summary and explicit disclosure choices
#[test]
fn global_detail_modes_respect_bot_summary_and_explicit_disclosure_choices() {
    let mut h = mount_with(
        State {
            steps: sample_turn(),
            duration_ms: 18_000,
            live: false,
            level: BotChatActivityLevel::Summary,
            mode: WorkDetailsMode::Verbose,
            retain_details: false,
            recap_state: BotActivityRecapState::default(),
        },
        view,
    );
    assert!(!has_role_name(&h, "list", "Steps"));

    h.update(|s, _| s.level = BotChatActivityLevel::Detailed);
    h.settle();
    assert!(has_role_name(&h, "list", "Steps"));

    h.click("bot-recap-toggle");
    h.update(|s, _| s.mode = WorkDetailsMode::Detailed);
    h.update(|s, _| s.retain_details = true);
    h.settle();
    assert!(!has_role_name(&h, "list", "Steps"));
}
