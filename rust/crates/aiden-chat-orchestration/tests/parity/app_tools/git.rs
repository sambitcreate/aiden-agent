//! `main/services/git-manage-tool.test.ts`, the tool's own part.

use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::git::{Comparison, GitManagePort, aiden_git_tool};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::{answer, at, call, refused};

#[derive(Default)]
struct Port(Mutex<Vec<String>>);

type Signal<'a> = Option<&'a AbortSignal>;

impl GitManagePort for Port {
    fn status(&self, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "branch": "main" }))
    }
    fn diff(&self, _: &str, _: Signal<'_>) -> Result<(String, bool), String> {
        Ok(("a".repeat(20_000), false))
    }
    fn branches(&self, _: Signal<'_>) -> Result<Vec<String>, String> {
        Ok(vec!["main".to_owned()])
    }
    fn compare(&self, target: &str, _: Signal<'_>) -> Result<Comparison, String> {
        let files = (0..201).map(|at| json!({ "path": format!("f{at}"), "status": "M" })).collect();
        Ok(Comparison { base_ref: target.to_owned(), ahead: 1, behind: 0, files })
    }
    fn create_branch(&self, name: &str, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "branch": name }))
    }
    fn checkout(&self, name: &str, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "branch": name }))
    }
    fn commit(&self, call_id: &str, message: &str, _: bool, _: Signal<'_>) -> Result<Value, String> {
        self.0.lock().unwrap().push(format!("{call_id}: {message}"));
        Ok(json!({ "summary": "ok" }))
    }
    fn push(&self, call_id: &str, _: bool, _: Signal<'_>) -> Result<Value, String> {
        self.0.lock().unwrap().push(call_id.to_owned());
        Ok(json!({ "pushed": true }))
    }
}

#[test]
fn a_read_only_workspace_never_writes_and_paths_stay_inside() {
    let tool = aiden_git_tool(false, Arc::new(Port::default()));
    for action in ["create_branch", "checkout", "commit", "push"] {
        refused(&tool, json!({ "action": action, "branch": "x", "message": "x" }), "read-only");
    }
    for path in ["../secret.env", "/etc/passwd", "a\\..\\b"] {
        refused(&tool, json!({ "action": "diff", "path": path }), "Invalid workspace-relative path");
    }
    refused(&tool, json!({ "action": "compare", "targetRef": "--output=x" }), "Invalid targetRef");
}

#[test]
fn long_answers_are_cut_and_say_so() {
    let tool = aiden_git_tool(false, Arc::new(Port::default()));
    let diff = answer(&tool, json!({ "action": "diff", "path": "src/app.ts" }));
    assert_eq!((at(&diff, "truncated").as_bool(), at(&diff, "diff").as_str().unwrap().len()), (Some(true), 16_000));
    let compare = answer(&tool, json!({ "action": "compare" }));
    assert_eq!(at(&compare, "files").as_array().unwrap().len(), 200);
    assert_eq!((at(&compare, "totalFiles").as_i64(), at(&compare, "baseRef").as_str()), (Some(201), Some("main")));
}

/// The port finds what the person approved by the call's id.
#[test]
fn commit_and_push_carry_their_call_id() {
    let port = Arc::new(Port::default());
    let tool = aiden_git_tool(true, port.clone());
    call(&tool, json!({ "action": "commit", "message": " Fix it " })).unwrap();
    call(&tool, json!({ "action": "push" })).unwrap();
    assert_eq!(*port.0.lock().unwrap(), ["call-1: Fix it", "call-1"]);
}
