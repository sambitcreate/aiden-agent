//! port-of: main/handlers/bot-issues.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_issues::{
    BOT_ISSUES_ACT_CHANNEL, BOT_ISSUES_LIST_CHANNEL, BotIssueHandlerPort, bot_issue_to_value,
    register_bot_issue_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bots::issues::BotIssueActResult;
use aiden_json::{Value, json};
use aiden_shared::bots::issues::{BotIssue, BotIssueAction, BotIssueKind, bot_issue_action_of, bot_issue_of};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

fn sample_issue() -> BotIssue {
    BotIssue {
        id: "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c".to_owned(),
        bot_id: "bot:ada".to_owned(),
        kind: BotIssueKind::RoutineFailed,
        dedupe_key: "routine:r1:failed".to_owned(),
        title: "Ada couldn\u{2019}t finish your morning briefing".to_owned(),
        body: "The model was unavailable, so nothing ran.".to_owned(),
        routine_id: Some("r1".to_owned()),
        actions: vec![BotIssueAction::ResumeRoutine { routine_id: "r1".to_owned() }, BotIssueAction::StopRun],
        created_at: 1_000.0,
        resolved_at: None,
        resolution: None,
        access: None,
    }
}

struct RecordingIssues {
    result: BotIssueActResult,
    acts: Arc<Mutex<Vec<(String, String, BotIssueAction)>>>,
    lists: Arc<Mutex<Vec<(String, Option<bool>)>>>,
}

#[async_trait]
impl BotIssueHandlerPort for RecordingIssues {
    async fn act(&self, bot_id: &str, issue_id: &str, action: BotIssueAction) -> IpcResult<BotIssueActResult> {
        self.acts.lock().unwrap().push((bot_id.to_owned(), issue_id.to_owned(), action));
        Ok(self.result)
    }

    async fn list(&self, bot_id: &str, open: Option<bool>) -> IpcResult<Vec<BotIssue>> {
        self.lists.lock().unwrap().push((bot_id.to_owned(), open));
        Ok(vec![sample_issue()])
    }
}

fn setup(
    result: BotIssueActResult,
) -> (BotHandlerRegistry, Arc<Mutex<Vec<(String, String, BotIssueAction)>>>, Arc<Mutex<Vec<(String, Option<bool>)>>>) {
    let acts = Arc::new(Mutex::new(Vec::new()));
    let lists = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BotHandlerRegistry::new();
    register_bot_issue_handlers(
        &mut registry,
        Arc::new(RecordingIssues { result, acts: acts.clone(), lists: lists.clone() }),
    );
    (registry, acts, lists)
}

fn act_payload(overrides: Value) -> Value {
    let mut base = json!({
        "botId": "bot:ada",
        "issueId": "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c",
        "action": { "kind": "resume_routine", "routineId": "r1" }
    });
    if let Some(obj) = overrides.as_object() {
        for (k, v) in obj {
            base.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
    }
    base
}

/// ts: bots:issues:act carries the offered action to the service and reports it settled
#[tokio::test]
async fn issues_act_carries_offered_action_and_reports_settled() {
    let (registry, acts, _) = setup(BotIssueActResult::Done);
    assert_eq!(
        registry.invoke_live(BOT_ISSUES_ACT_CHANNEL, act_payload(json!({}))).await.unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(
        *acts.lock().unwrap(),
        vec![(
            "bot:ada".to_owned(),
            "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c".to_owned(),
            BotIssueAction::ResumeRoutine { routine_id: "r1".to_owned() }
        )]
    );
}

/// ts: desktop issue actions opt into allow_folder without accepting model-supplied authorization
#[tokio::test]
async fn desktop_issue_actions_opt_into_allow_folder_without_forged_authorization() {
    let (registry, acts, _) = setup(BotIssueActResult::Done);
    let err = registry
        .invoke_live(
            BOT_ISSUES_ACT_CHANNEL,
            act_payload(json!({ "action": { "kind": "allow_folder", "authorization": { "policyRevision": "fake" } } })),
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid bot issue"), "unexpected: {err}");
    assert_eq!(
        registry
            .invoke_live(BOT_ISSUES_ACT_CHANNEL, act_payload(json!({ "action": { "kind": "allow_folder" } })))
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(acts.lock().unwrap()[0].2, BotIssueAction::AllowFolder);
}

/// ts: bots:issues:act rejects unknown action kinds
#[tokio::test]
async fn issues_act_rejects_unknown_action_kinds() {
    let (registry, acts, _) = setup(BotIssueActResult::Done);
    let malformed = vec![
        json!(null),
        json!("stop_run"),
        json!([]),
        act_payload(json!({ "action": { "kind": "restart_everything" } })),
        act_payload(json!({ "action": { "kind": "resume_routine" } })),
        act_payload(json!({ "action": { "kind": "resume_routine", "routineId": "" } })),
        act_payload(json!({ "action": { "kind": "resume_routine", "routineId": "../r1" } })),
        act_payload(json!({ "action": { "kind": "stop_run", "reason": "because" } })),
        act_payload(json!({ "action": { "kind": "open_settings", "section": "billing" } })),
        act_payload(json!({ "issueId": "" })),
        act_payload(json!({ "issueId": "has spaces" })),
        act_payload(json!({ "extra": true })),
    ];
    for input in malformed {
        let err = registry.invoke_live(BOT_ISSUES_ACT_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid bot issue"), "unexpected: {err}");
    }
    assert!(acts.lock().unwrap().is_empty());
}

/// ts: bots:issues:act says a settled issue is not open, and refuses an action the issue does not offer
#[tokio::test]
async fn issues_act_reports_not_open_and_refuses_unoffered_action() {
    let (settled, _, _) = setup(BotIssueActResult::NotOpen);
    assert_eq!(
        settled.invoke_live(BOT_ISSUES_ACT_CHANNEL, act_payload(json!({}))).await.unwrap(),
        json!({ "result": "not_open" })
    );
    let (invalid, _, _) = setup(BotIssueActResult::Invalid);
    let err = invalid.invoke_live(BOT_ISSUES_ACT_CHANNEL, act_payload(json!({}))).await.unwrap_err();
    assert!(err.contains("doesn\u{2019}t fit this issue"), "unexpected: {err}");
}

/// ts: bots:issues:list reads one Bot's issues, filtered to open ones when asked
#[tokio::test]
async fn issues_list_reads_one_bots_issues_with_optional_open_filter() {
    let (registry, _, lists) = setup(BotIssueActResult::Done);
    let expected = Value::Array(vec![bot_issue_to_value(&sample_issue())]);
    assert_eq!(
        registry.invoke_live(BOT_ISSUES_LIST_CHANNEL, json!({ "botId": "bot:ada", "open": true })).await.unwrap(),
        expected
    );
    assert_eq!(registry.invoke_live(BOT_ISSUES_LIST_CHANNEL, json!({ "botId": "bot:ada" })).await.unwrap(), expected);
    assert_eq!(*lists.lock().unwrap(), vec![("bot:ada".to_owned(), Some(true)), ("bot:ada".to_owned(), None)]);
    for input in [
        json!(null),
        json!({ "botId": "bot:ada", "open": "yes" }),
        json!({ "botId": "bot:ada", "extra": true }),
        json!({ "botId": "" }),
    ] {
        let err = registry.invoke_live(BOT_ISSUES_LIST_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid bot"), "unexpected: {err}");
    }
}

/// ts: access dismissal is an explicit closed-vocabulary action, never a grant payload
#[tokio::test]
async fn access_dismissal_is_explicit_closed_vocabulary_action() {
    let (registry, acts, _) = setup(BotIssueActResult::Done);
    assert_eq!(bot_issue_action_of(&json!({ "kind": "dismiss_access" }), false), None);
    assert_eq!(bot_issue_action_of(&json!({ "kind": "dismiss_access" }), true), Some(BotIssueAction::DismissAccess));
    let err = registry
        .invoke_live(
            BOT_ISSUES_ACT_CHANNEL,
            act_payload(
                json!({ "action": { "kind": "dismiss_access", "authorization": { "policyRevision": "fake" } } }),
            ),
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid bot issue"), "unexpected: {err}");
    assert_eq!(
        registry
            .invoke_live(BOT_ISSUES_ACT_CHANNEL, act_payload(json!({ "action": { "kind": "dismiss_access" } })))
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(
        acts.lock().unwrap().iter().map(|a| a.2.clone()).collect::<Vec<_>>(),
        vec![BotIssueAction::DismissAccess]
    );
}

/// ts: access-only actions cannot be decoded on ordinary issues
#[test]
fn access_only_actions_cannot_be_decoded_on_ordinary_issues() {
    for kind in ["allow_folder", "dismiss_access"] {
        let mut ordinary = bot_issue_to_value(&sample_issue());
        ordinary.as_object_mut().unwrap().insert("actions".to_owned(), json!([{ "kind": kind }]));
        assert_eq!(bot_issue_of(&ordinary, None), None);

        let mut access_needed = ordinary.clone();
        access_needed.as_object_mut().unwrap().insert("kind".to_owned(), json!("access_needed"));
        let decoded = bot_issue_of(&access_needed, None).expect("access_needed should decode");
        assert_eq!(
            decoded.actions,
            vec![if kind == "allow_folder" { BotIssueAction::AllowFolder } else { BotIssueAction::DismissAccess }]
        );
    }
}
