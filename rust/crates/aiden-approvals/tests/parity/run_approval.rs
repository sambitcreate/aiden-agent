//! port-of: main/services/approval-gate/run-approval.test.ts

use std::cell::RefCell;
use std::collections::BTreeSet;

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass, WorkspaceApprovalPolicy};
use aiden_approvals::run_approval::{
    ApprovalCeiling, GenerationApprovalInput, LegacyAccess, RunApprovalPorts, approval_ceiling_of,
    current_workspace_approval, generation_approval_policy, legacy_access_of,
};
use aiden_json::{Value, json};

fn workspace(fields: Value) -> Value {
    let mut base =
        json!({"id": "worktree-1", "name": "app", "folderPath": "/tmp/app", "permission": "ask", "createdAt": 0});
    if let (Some(target), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in extra.iter() {
            target.insert(key.clone(), value.clone());
        }
    }
    base
}

fn ask_lead() -> ApprovalCeiling {
    ApprovalCeiling { mode: ApprovalMode::Ask, mac_grants: vec![], chat_only: false }
}

fn input(workspace: &Value, ceiling: Option<ApprovalCeiling>) -> GenerationApprovalInput {
    GenerationApprovalInput {
        workspace: Some(workspace.clone()),
        bot_bound: false,
        mode: None,
        permission: None,
        ceiling,
    }
}

/// ts: a started chat in a Never-ask worktree under an Ask lead asks, and loses Full reach
#[test]
fn a_started_chat_in_a_never_ask_worktree_under_an_ask_lead_asks_and_loses_full_reach() {
    let never = workspace(json!({"approvalMode": "never", "macGrants": {"shell": true, "files": true}}));
    let alone = generation_approval_policy(&input(&never, None), || json!({"approvalMode": "auto"})).unwrap();
    assert_eq!(alone.mode, ApprovalMode::Never);
    let started =
        generation_approval_policy(&input(&never, Some(ask_lead())), || json!({"approvalMode": "auto"})).unwrap();
    assert_eq!(started.mode, ApprovalMode::Ask);
    assert_eq!(started.mac_grants.len(), 0);
    assert_eq!(legacy_access_of(&started), LegacyAccess::Ask);
}

struct Ports {
    current: RefCell<Value>,
}

impl RunApprovalPorts for Ports {
    fn get_settings(&self) -> Value {
        json!({"approvalMode": "ask"})
    }
    fn get_workspace(&self, _id: &str) -> Option<Value> {
        Some(self.current.borrow().clone())
    }
}

/// ts: a mode change in the middle of a started chat's turn still stays under the ceiling
#[test]
fn a_mode_change_in_the_middle_of_a_started_chats_turn_still_stays_under_the_ceiling() {
    let ports = Ports { current: RefCell::new(workspace(json!({"approvalMode": "ask"}))) };
    let lead = ask_lead();
    assert_eq!(current_workspace_approval(&ports, "worktree-1", Some(&lead)).unwrap().mode, ApprovalMode::Ask);
    *ports.current.borrow_mut() = workspace(json!({"approvalMode": "never", "permission": "full"}));
    assert_eq!(current_workspace_approval(&ports, "worktree-1", None).unwrap().mode, ApprovalMode::Never);
    let reread = current_workspace_approval(&ports, "worktree-1", Some(&lead)).unwrap();
    assert_eq!(reread.mode, ApprovalMode::Ask);
    assert!(!reread.legacy_full);
}

/// ts: the ceiling keeps the stricter mode, only the Mac grants both allow, and Chat only from either
#[test]
fn the_ceiling_keeps_the_stricter_mode_only_the_mac_grants_both_allow_and_chat_only_from_either() {
    let settings = || json!({"approvalMode": "auto"});
    let child = workspace(json!({"approvalMode": "auto", "macGrants": {"shell": true, "computer-use": true}}));
    let lead = approval_ceiling_of(&WorkspaceApprovalPolicy {
        mode: ApprovalMode::Never,
        customized: true,
        chat_only: false,
        mac_grants: [MacGrantClass::Shell, MacGrantClass::Files].into_iter().collect::<BTreeSet<_>>(),
        legacy_full: false,
    });
    let policy = generation_approval_policy(&input(&child, Some(lead.clone())), settings).unwrap();
    assert_eq!(policy.mode, ApprovalMode::Auto);
    assert_eq!(policy.mac_grants.iter().copied().collect::<Vec<_>>(), vec![MacGrantClass::Shell]);
    assert!(!policy.chat_only);
    let chat_only = ApprovalCeiling { chat_only: true, ..lead };
    let chat_only_lead = generation_approval_policy(&input(&child, Some(chat_only)), settings).unwrap();
    assert!(chat_only_lead.chat_only);
    assert_eq!(legacy_access_of(&chat_only_lead), LegacyAccess::None);
}
