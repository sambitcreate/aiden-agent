//! port-of: renderer/components/bots/bot-issue-card.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_issue_card::{
    BOT_DISMISSED_UNKNOWN_COST_HINT, BotIssue, BotIssueAction, BotIssueAnswer, BotIssueCard, BotIssueKind,
    BotIssueSettingsSection, bot_issue_card,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

struct IssueHost {
    issue: BotIssue,
    busy: Option<String>,
    actions: Vec<BotIssueAction>,
    in_chat: bool,
    can_resume: bool,
    resumed: usize,
}

impl IssueHost {
    fn new(issue: BotIssue) -> Self {
        Self { issue, busy: None, actions: Vec::new(), in_chat: false, can_resume: false, resumed: 0 }
    }
}

fn view(host: &IssueHost, cx: &mut Cx<IssueHost>) -> El {
    let look = Look::fallback(cx.system_dark());
    let card = BotIssueCard {
        key: "issue",
        issue: &host.issue,
        busy: host.busy.as_deref(),
        in_chat: host.in_chat,
        can_resume_run: host.can_resume,
    };
    let answer = |s: &mut IssueHost, answer| match answer {
        BotIssueAnswer::Act(action) => s.actions.push(action),
        BotIssueAnswer::ResumeRun => s.resumed += 1,
    };
    bot_issue_card(&card, answer, &look.p, &look.t)
}

fn sample_issue() -> BotIssue {
    BotIssue {
        kind: BotIssueKind::RoutineFailed,
        dedupe_key: "routine:r1:failed".to_owned(),
        title: "Ada couldn’t finish your morning briefing".to_owned(),
        body: "The model was unavailable, so nothing ran.".to_owned(),
        actions: vec![BotIssueAction::KeepWaiting, BotIssueAction::StopRun],
    }
}

fn button_names(h: &Harness<IssueHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn focus_button(h: &mut Harness<IssueHost>, name: &str) -> String {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    let key = node.key().to_owned();
    h.focus(&key);
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(key.clone()));
    key
}

fn click_button(h: &mut Harness<IssueHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    let key = node.key().to_owned();
    assert!(h.click(&key), "click {name}");
    h.settle();
}

/// ts: an open issue shows its title, body and action buttons and calls onAct
#[test]
fn an_open_issue_shows_its_title_body_and_action_buttons_and_calls_on_act() {
    let issue = sample_issue();
    let mut h = Harness::mount(IssueHost::new(issue.clone()), view, (720.0, 480.0), false);
    assert!(h.by_role("group", &issue.title).is_some());
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some(issue.body.as_str())));
    assert_eq!(button_names(&h), vec!["Keep waiting", "Stop run"]);
    click_button(&mut h, "Stop run");
    assert_eq!(h.state().actions, vec![BotIssueAction::StopRun]);
    assert_eq!(h.state().actions.len(), 1, "one answer per click");
}

/// ts: an access issue offers Allow this folder and calls onAct with allow_folder
#[test]
fn an_access_issue_offers_allow_this_folder_and_calls_on_act_with_allow_folder() {
    let mut issue = sample_issue();
    issue.kind = BotIssueKind::AccessNeeded;
    issue.actions = vec![BotIssueAction::AllowFolder];
    let mut h = Harness::mount(IssueHost::new(issue), view, (720.0, 480.0), false);
    let key = focus_button(&mut h, "Allow this folder");
    assert!(h.click(&key));
    h.settle();
    assert_eq!(h.state().actions, vec![BotIssueAction::AllowFolder]);
}

/// ts: buttons keep focus-visible styling
#[test]
fn buttons_keep_focus_visible_styling() {
    let issue = sample_issue();
    let mut h = Harness::mount(IssueHost::new(issue), view, (720.0, 480.0), false);
    let buttons = h.all_by_role("button");
    assert_eq!(buttons.len(), 2);
    for node in &buttons {
        assert!(node.info.focusable, "button is a Tab stop");
        assert_eq!(node.info.role, "button");
    }
    for name in ["Keep waiting", "Stop run"] {
        let node = h.by_role("button", name).expect("button");
        let key = node.key().to_owned();
        h.focus(&key);
        assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(key), "{name}");
    }
}

/// ts: an access issue has a Not now exit that sends only dismissal
#[test]
fn an_access_issue_has_a_not_now_exit_that_sends_only_dismissal() {
    let mut issue = sample_issue();
    issue.kind = BotIssueKind::AccessNeeded;
    issue.actions = vec![BotIssueAction::DismissAccess, BotIssueAction::OpenSettings(BotIssueSettingsSection::Access)];
    let mut h = Harness::mount(IssueHost::new(issue), view, (720.0, 480.0), false);
    assert_eq!(button_names(&h), vec!["Not now", "Review access"]);
    let key = focus_button(&mut h, "Not now");
    assert!(h.click(&key));
    h.settle();
    assert_eq!(h.state().actions, vec![BotIssueAction::DismissAccess]);
}

/// ts: in-chat execution-cost cards replace the no-op Open chat button with Resume when interrupted or a hint when dismissed
#[test]
fn in_chat_execution_cost_cards_replace_open_chat_with_resume_or_dismissed_hint() {
    let mut cost_issue = sample_issue();
    cost_issue.kind = BotIssueKind::PreflightFailed;
    cost_issue.dedupe_key = "execution-cost:dispatch-1".to_owned();
    cost_issue.title = "Review this run before resuming".to_owned();
    cost_issue.body =
        "500: Connection error — The prior provider request may have incurred charges, but its cost is unknown."
            .to_owned();
    cost_issue.actions = vec![BotIssueAction::OpenChat];

    let mut host = IssueHost::new(cost_issue.clone());
    host.in_chat = true;
    host.can_resume = true;
    let mut h = Harness::mount(host, view, (720.0, 480.0), false);
    assert!(h.by_role("button", "Open chat").is_none());
    click_button(&mut h, "Resume");
    assert_eq!(h.state().resumed, 1);

    // After the interrupted turn is dismissed, no dead button remains and the hint explains how to confirm.
    h.update(|s, _| s.can_resume = false);
    h.settle();
    assert!(h.by_role("button", "Open chat").is_none());
    assert!(h.by_role("button", "Resume").is_none());
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some(BOT_DISMISSED_UNKNOWN_COST_HINT)));
}
