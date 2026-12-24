//! `main/services/github/pull-request-tool.test.ts`, the tool's own part.

use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::pull_request::{
    MergeRequest, NewPullRequest, PullRequestPort, pull_request_tool,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::{answer, at, call, is_outside, refused};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

type Signal<'a> = Option<&'a AbortSignal>;

#[derive(Default)]
struct Port {
    merges: Mutex<Vec<MergeRequest>>,
    human: Mutex<Vec<bool>>,
}

impl PullRequestPort for Port {
    fn current(&self, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "number": 42 }))
    }
    fn checks(&self, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "number": 42, "source": "a trusted friend" }))
    }
    fn job_log(&self, _: u64, _: Signal<'_>) -> Result<String, String> {
        Ok(format!("{}{}", "x".repeat(20_000), "end"))
    }
    fn rerun_failed(&self, run: u64, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "runId": run, "requested": true }))
    }
    fn create(&self, input: &NewPullRequest, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "title": input.title }))
    }
    fn reply(&self, thread: &str, _: &str, human: bool, _: Signal<'_>) -> Result<Value, String> {
        self.human.lock().unwrap().push(human);
        Ok(json!({ "threadId": thread }))
    }
    fn resolve(&self, thread: &str, human: bool, _: Signal<'_>) -> Result<Value, String> {
        self.human.lock().unwrap().push(human);
        Ok(json!({ "threadId": thread }))
    }
    fn merge(&self, input: &MergeRequest, _: Signal<'_>) -> Result<Value, String> {
        self.merges.lock().unwrap().push(input.clone());
        Ok(json!({ "merged": !input.auto }))
    }
}

#[test]
fn nothing_only_a_person_may_do_runs_unattended_or_read_only() {
    let port = Arc::new(Port::default());
    let read_only = pull_request_tool(false, false, port.clone());
    refused(&read_only, json!({ "action": "rerun_failed", "runId": 202 }), "read-only");
    let unattended = pull_request_tool(true, true, port.clone());
    for action in ["merge", "enable_auto_merge"] {
        let args = json!({ "action": action, "pullNumber": 42, "expectedHeadSha": SHA });
        refused(&unattended, args, "explicit human approval");
    }
    for action in ["reply_thread", "resolve_thread"] {
        let args = json!({ "action": action, "threadId": "t1", "body": "hi", "isHumanThread": true });
        refused(&unattended, args, "not allowed unattended");
        // A thread only bots wrote in may be answered; the port still checks that it is one.
        call(&unattended, json!({ "action": action, "threadId": "t1", "body": "hi" })).unwrap();
    }
    assert_eq!(*port.human.lock().unwrap(), [false, false]);
    assert!(port.merges.lock().unwrap().is_empty());
}

#[test]
fn everything_github_says_is_outside_content() {
    let tool = pull_request_tool(true, false, Arc::new(Port::default()));
    for args in [
        json!({ "action": "read" }),
        json!({ "action": "job_logs", "jobId": 101 }),
        json!({ "action": "rerun_failed", "runId": 1 }),
        json!({ "action": "create", "title": "New" }),
    ] {
        let result = call(&tool, args).unwrap();
        assert!(is_outside(&result));
        assert!(result.first_text().unwrap().starts_with(r#"{"source":"github_external_untrusted""#));
    }
    let log = answer(&tool, json!({ "action": "job_logs", "jobId": 101 }));
    let tail = at(&log, "logTail").as_str().unwrap();
    assert_eq!((at(&log, "truncated").as_bool(), tail.len(), tail.ends_with("end")), (Some(true), 14_000, true));
}

#[test]
fn a_merge_needs_the_whole_commit_id() {
    let port = Arc::new(Port::default());
    let tool = pull_request_tool(true, false, port.clone());
    let merge = |sha: &str| json!({ "action": "enable_auto_merge", "pullNumber": 42, "expectedHeadSha": sha });
    refused(&tool, merge("0123456789ab"), "full 40-character expectedHeadSha");
    refused(&tool, merge(&"z".repeat(40)), "full 40-character expectedHeadSha");
    call(&tool, merge(SHA)).unwrap();
    let expected = MergeRequest { number: 42, expected_head: SHA.to_owned(), method: "squash".to_owned(), auto: true };
    assert_eq!(*port.merges.lock().unwrap(), [expected]);
}
