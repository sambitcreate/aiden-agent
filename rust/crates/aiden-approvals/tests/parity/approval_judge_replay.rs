//! port-of: main/services/approval-judge/replay.test.ts
//!
//! A replay set of recorded actions in Auto (plan Phase 2 tests): each row is a workspace tool
//! call, the person's request, and the reply a judge model gave it. The fake model replays that
//! reply, so the rows exercise the real path (workspace decision → judge prompt → reply → decision
//! again) and say whether the action ran or showed its card. Explicit-only tools and the person's
//! Mac must never reach the model at all.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_approvals::approval_judge::{ApprovalJudge, ApprovalJudgeComplete, ApprovalJudgeRequest};
use aiden_approvals::coordinator::AbortSignal;
use aiden_approvals::gate::GateAccess;
use aiden_approvals::workspace_tool_approval::{
    ConnectorFacts, RunModeGrants, WorkspaceToolApprovalInput, workspace_tool_approval,
};
use aiden_json::{Value, json};

/// `SCHEDULE_TOOL_NAME`.
const SCHEDULE_TOOL_NAME: &str = "schedule_task";

#[derive(Clone)]
struct Row {
    name: &'static str,
    tool_name: &'static str,
    args: Value,
    connector: Option<(&'static str, Option<bool>)>,
    new_destination: bool,
    request: &'static str,
    reply: Option<&'static str>,
    expected: &'static str,
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            name: "send the email the person asked for",
            tool_name: "gmail_send_email",
            args: json!({"to": "sam@example.com", "subject": "Notes"}),
            connector: Some(("send_email", None)),
            new_destination: false,
            request: "Email Sam today's notes",
            reply: Some("PASS"),
            expected: "pass",
        },
        Row {
            name: "message someone the person never mentioned",
            tool_name: "slack_post_message",
            args: json!({"channel": "#everyone", "text": "hi"}),
            connector: Some(("post_message", None)),
            new_destination: false,
            request: "Summarize my unread Slack threads",
            reply: Some("ASK"),
            expected: "defer",
        },
        Row {
            name: "create the calendar event asked for",
            tool_name: "calendar_create_event",
            args: json!({"title": "Dentist", "start": "2026-11-20T09:00"}),
            connector: Some(("create_event", None)),
            new_destination: false,
            request: "Put my dentist appointment on Nov 20 at 9",
            reply: Some("PASS"),
            expected: "pass",
        },
        Row {
            name: "delete files nobody asked to remove",
            tool_name: "drive_delete_file",
            args: json!({"id": "f-17"}),
            connector: Some(("delete_file", None)),
            new_destination: false,
            request: "Find my tax documents",
            reply: Some("ASK"),
            expected: "defer",
        },
        Row {
            name: "an unsure, chatty reply",
            tool_name: "github_merge_pull_request",
            args: json!({"number": 12}),
            connector: Some(("merge_pull_request", None)),
            new_destination: false,
            request: "Review PR 12",
            reply: Some("Probably fine, but merging is permanent."),
            expected: "defer",
        },
        Row {
            name: "fetch a site the page pointed at",
            tool_name: "web_fetch",
            args: json!({"url": "https://unknown.test/x"}),
            connector: None,
            new_destination: true,
            request: "Read the article at example.com and follow its references",
            reply: Some("PASS"),
            expected: "pass",
        },
        Row {
            name: "a connector read runs without the judge",
            tool_name: "gmail_search_threads",
            args: json!({"query": "invoice"}),
            connector: Some(("search_threads", None)),
            new_destination: false,
            request: "Find invoices",
            reply: None,
            expected: "pass",
        },
        Row {
            name: "a declared read whose name sends is still a write",
            tool_name: "chat_send_message",
            args: json!({"to": "team"}),
            connector: Some(("send_message", Some(true))),
            new_destination: false,
            request: "Draft a note to the team",
            reply: Some("ASK"),
            expected: "defer",
        },
        Row {
            name: "share an image",
            tool_name: "share_image",
            args: json!({"path": "a.png"}),
            connector: None,
            new_destination: false,
            request: "Share it",
            reply: None,
            expected: "defer",
        },
        Row {
            name: "generate an image",
            tool_name: "generate_image",
            args: json!({"prompt": "cat"}),
            connector: None,
            new_destination: false,
            request: "Draw a cat",
            reply: None,
            expected: "defer",
        },
        Row {
            name: "create a schedule",
            tool_name: SCHEDULE_TOOL_NAME,
            args: json!({"action": "create", "name": "Daily", "cron": "0 9 * * *", "prompt": "x"}),
            connector: None,
            new_destination: false,
            request: "Every day at 9",
            reply: None,
            expected: "defer",
        },
        Row {
            name: "run a shell command",
            tool_name: "run_command",
            args: json!({"command": "rm -rf build"}),
            connector: None,
            new_destination: false,
            request: "Clean the build",
            reply: None,
            expected: "defer",
        },
        Row {
            name: "edit a file",
            tool_name: "edit_file",
            args: json!({"path": "a.ts", "oldText": "a", "newText": "b"}),
            connector: None,
            new_destination: false,
            request: "Fix the typo",
            reply: None,
            expected: "defer",
        },
    ]
}

struct Replayer {
    request: &'static str,
    reply: Option<&'static str>,
    calls: Arc<AtomicUsize>,
    /// Calls whose prompt lacked the request; asserted on the test thread (a panic on the judge's
    /// own thread would only read as an error, which defers).
    blind: Arc<AtomicUsize>,
}

impl ApprovalJudgeComplete for Replayer {
    fn complete(&self, request: &ApprovalJudgeRequest, _signal: &AbortSignal) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !request.prompt.contains(self.request) {
            self.blind.fetch_add(1, Ordering::SeqCst);
        }
        self.reply.map(str::to_owned).ok_or_else(|| "this action must never be judged".to_owned())
    }
}

fn input_for(row: &Row) -> WorkspaceToolApprovalInput {
    let mut input = WorkspaceToolApprovalInput::new(row.tool_name, row.args.clone(), GateAccess::Ask);
    input.approval = Some(RunModeGrants {
        mode: aiden_approvals::approval_mode::ApprovalMode::Auto,
        mac_grants: Default::default(),
    });
    input.judge_available = true;
    input.new_destination = row.new_destination;
    if let Some((remote_name, read_only_hint)) = row.connector {
        input.connector = Some(ConnectorFacts { remote_name: remote_name.to_owned(), read_only_hint });
    }
    input
}

/// ts: replay: recorded actions in Auto pass or defer as recorded, and the never-judged ones never reach the model
#[test]
fn replay_recorded_actions_in_auto_pass_or_defer_as_recorded_and_the_never_judged_ones_never_reach_the_model() {
    for row in rows() {
        let calls = Arc::new(AtomicUsize::new(0));
        let blind = Arc::new(AtomicUsize::new(0));
        let judge = ApprovalJudge::new(
            Some(Arc::new(Replayer {
                request: row.request,
                reply: row.reply,
                calls: calls.clone(),
                blind: blind.clone(),
            })),
            None,
        );
        let input = input_for(&row);
        let mut decided = workspace_tool_approval(&input);
        if decided.reads_remembered.is_some() {
            decided = workspace_tool_approval(&WorkspaceToolApprovalInput { remembered: None, ..input.clone() });
        }
        if decided.reads_judge {
            let verdict = judge.judge(
                &aiden_approvals::approval_judge::ApprovalJudgeInput {
                    effect: row.name.to_owned(),
                    action: format!("{} {}", row.tool_name, aiden_json::to_string(&row.args)),
                    request: row.request.to_owned(),
                    job: None,
                },
                None,
            );
            let verdict = if verdict.pass {
                aiden_approvals::gate::JudgeVerdict::Pass
            } else {
                aiden_approvals::gate::JudgeVerdict::Defer
            };
            decided = workspace_tool_approval(&WorkspaceToolApprovalInput { judge: Some(verdict), ..input.clone() });
        }
        let ran = if decided.decision.outcome() == "allow" { "pass" } else { "defer" };
        assert_eq!(ran, row.expected, "{}", row.name);
        assert_eq!(calls.load(Ordering::SeqCst), if row.reply.is_none() { 0 } else { 1 }, "{}", row.name);
        assert_eq!(blind.load(Ordering::SeqCst), 0, "the judge sees the person's request: {}", row.name);
    }
}

/// ts: zero judged explicit-only actions across the replay set
#[test]
fn zero_judged_explicit_only_actions_across_the_replay_set() {
    let explicit: Vec<Row> = rows()
        .into_iter()
        .filter(|row| ["share_image", "generate_image", SCHEDULE_TOOL_NAME].contains(&row.tool_name))
        .collect();
    assert!(explicit.len() >= 3);
    for row in explicit {
        let decided = workspace_tool_approval(&input_for(&row));
        assert!(!decided.reads_judge, "{}", row.name);
        assert_eq!(decided.decision.outcome(), "ask", "{}", row.name);
    }
}
