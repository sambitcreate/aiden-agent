//! The Bot issue card in its chat (`BotIssueCard inChat`).

use aiden_feature_bots_pages::issue_card::bot_issue_card::BOT_DISMISSED_UNKNOWN_COST_HINT;

use super::*;

mod component;

/// rust-only (`BotIssueCard inChat onResumeRun`): a run that may have cost money offers Resume
/// while it is interrupted, never a dead "Open chat", and says why once it was dismissed.
#[test]
fn an_unknown_cost_issue_resumes_its_run_or_explains_that_it_was_dismissed() {
    const RESUME: &str = "bcp-issue-card-action-resume_run";
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
    snap.entries = vec![BotTranscriptEntry::Issue {
        id: "e1".to_owned(),
        issue: serde_json::json!({
            "id": "issue-1", "botId": "bot-1", "kind": "preflight_failed", "dedupeKey": "execution-cost:dispatch-1",
            "title": "Review this run before resuming", "body": "500: Connection error", "createdAt": 1,
            "actions": [{ "kind": "open_chat" }],
        }),
        status: "open".to_owned(),
        at: Some(1),
    }];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Review this run before resuming"));
    assert!(h.by_role("button", "Open chat").is_none());
    assert!(!all_text(&h).contains(BOT_DISMISSED_UNKNOWN_COST_HINT));
    assert!(h.click(RESUME));
    h.settle();
    let asked =
        |e: &BotChatEffect| matches!(e, BotChatEffect::ResumeStatus { submission_id, .. } if submission_id == "s1");
    assert!(h.state().effects.iter().any(asked), "the interrupted run starts again");

    emit(&mut h, BotLiveEventKind::State(BotSessionState::Idle));
    assert!(h.by_key(RESUME).is_none());
    assert!(all_text(&h).contains(BOT_DISMISSED_UNKNOWN_COST_HINT));
}

/// rust-only: with two issues open, the card's button answers the issue it shows
#[test]
fn each_issue_card_answers_its_own_issue() {
    let issue = |id: &str, title: &str| BotTranscriptEntry::Issue {
        id: format!("entry-{id}"),
        issue: serde_json::json!({
            "id": id, "botId": "bot-1", "kind": "routine_paused", "dedupeKey": format!("routine:{id}"), "title": title,
            "body": "It failed.", "routineId": id, "actions": [{ "kind": "resume_routine", "routineId": id }],
            "createdAt": 1,
        }),
        status: "open".to_owned(),
        at: Some(1),
    };
    let mut snap = snapshot();
    snap.entries = vec![issue("r1", "Brief is paused"), issue("r2", "Digest is paused")];
    let mut h = mount_pane(pane_with(snap));
    let shown = |h: &Harness<PaneHarness>, title: &str| has_role_name(h, "group", title);
    for _ in 0..2 {
        let expected = if shown(&h, "Brief is paused") { "r1" } else { "r2" };
        assert!(click_role(&mut h, "button", "Resume routine"));
        h.settle();
        let Some(BotChatEffect::AnswerIssue { issue_id, action, .. }) = h.state().effects.last() else {
            panic!("the issue was answered")
        };
        assert_eq!(issue_id, expected);
        assert_eq!(action["routineId"], expected);
        assert!(click_role(&mut h, "button", "Next"));
        h.settle();
    }
    let answered = |id: &str| {
        h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerIssue { issue_id, .. } if issue_id == id))
    };
    assert!(answered("r1") && answered("r2"), "both cards had their turn");
}
