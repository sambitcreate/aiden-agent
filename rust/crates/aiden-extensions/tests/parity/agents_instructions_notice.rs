//! port-of: renderer/shared/agents-instructions-notice.test.ts

use aiden_extensions::agents_instructions_notice::{
    AgentsInstructionNotice, AgentsInstructionNoticeKind, AgentsInstructionNoticeLog, AgentsInstructionScope,
    agents_instruction_notice_message, parse_agents_instruction_notice, parse_agents_instruction_notices,
};
use aiden_json::{Value, json};

fn sample_notice() -> AgentsInstructionNotice {
    AgentsInstructionNotice {
        scope: AgentsInstructionScope::Workspace,
        kind: AgentsInstructionNoticeKind::Truncated,
        size_bytes: 20_000,
        limit_bytes: 16_384,
        fingerprint: "0123456789abcdef".to_owned(),
    }
}

/// ts: notice copy names the file, its size and what Aiden did
#[test]
fn notice_copy_names_the_file_its_size_and_what_aiden_did() {
    assert_eq!(
        agents_instruction_notice_message(&AgentsInstructionNotice { size_bytes: 51_991, ..sample_notice() }),
        "This workspace's AGENTS.md is 51 KB, over the 16 KB limit. Aiden is using the first 16 KB."
    );
    assert_eq!(
        agents_instruction_notice_message(&AgentsInstructionNotice {
            scope: AgentsInstructionScope::Global,
            kind: AgentsInstructionNoticeKind::Skipped,
            size_bytes: 600 * 1024,
            ..sample_notice()
        }),
        "Your global AGENTS.md is 600 KB, too large to read. Aiden is responding without it."
    );
}

/// ts: only well-formed notices cross the IPC boundary
#[test]
fn only_well_formed_notices_cross_the_ipc_boundary() {
    let valid = json!({
        "scope": "workspace",
        "kind": "truncated",
        "sizeBytes": 20_000,
        "limitBytes": 16_384,
        "fingerprint": "0123456789abcdef",
        "extra": "dropped"
    });
    assert_eq!(parse_agents_instruction_notice(&valid), Some(sample_notice()));
    for bad in [
        Value::Null,
        json!([]),
        json!({ "scope": "bot", "kind": "truncated", "sizeBytes": 20_000, "limitBytes": 16_384, "fingerprint": "0123456789abcdef" }),
        json!({ "scope": "workspace", "kind": "failed", "sizeBytes": 20_000, "limitBytes": 16_384, "fingerprint": "0123456789abcdef" }),
        json!({ "scope": "workspace", "kind": "truncated", "sizeBytes": -1, "limitBytes": 16_384, "fingerprint": "0123456789abcdef" }),
        json!({ "scope": "workspace", "kind": "truncated", "sizeBytes": 20_000, "limitBytes": 0, "fingerprint": "0123456789abcdef" }),
        json!({ "scope": "workspace", "kind": "truncated", "sizeBytes": 1.5, "limitBytes": 16_384, "fingerprint": "0123456789abcdef" }),
        json!({ "scope": "workspace", "kind": "truncated", "sizeBytes": 20_000, "limitBytes": 16_384, "fingerprint": "../../etc" }),
    ] {
        assert_eq!(parse_agents_instruction_notice(&bad), None);
    }
    assert_eq!(parse_agents_instruction_notices(&json!([])), Some(Vec::new()));
    assert_eq!(parse_agents_instruction_notices(&json!([valid.clone()])), Some(vec![sample_notice()]));
    assert_eq!(parse_agents_instruction_notices(&json!([valid.clone(), { "bad": true }])), None);
    assert_eq!(parse_agents_instruction_notices(&json!([valid.clone(), valid.clone(), valid.clone()])), None);
    assert_eq!(parse_agents_instruction_notices(&valid), None);
}

/// ts: each chat announces a notice once, again after an edit, and after the file fit in between
#[test]
fn each_chat_announces_a_notice_once_again_after_an_edit_and_after_the_file_fit_in_between() {
    let mut log = AgentsInstructionNoticeLog::new();
    let n = sample_notice();
    assert_eq!(log.update("chat-1", std::slice::from_ref(&n)), vec![n.clone()]);
    assert_eq!(log.update("chat-1", std::slice::from_ref(&n)), Vec::new());
    assert_eq!(log.update("chat-2", std::slice::from_ref(&n)), vec![n.clone()]);

    let edited = AgentsInstructionNotice { fingerprint: "fedcba9876543210".to_owned(), ..n.clone() };
    assert_eq!(log.update("chat-1", std::slice::from_ref(&edited)), vec![edited.clone()]);
    assert_eq!(log.update("chat-1", &[]), Vec::new());
    assert_eq!(log.update("chat-1", std::slice::from_ref(&edited)), vec![edited.clone()]);

    let global = AgentsInstructionNotice { scope: AgentsInstructionScope::Global, ..n };
    assert_eq!(log.update("chat-1", &[edited, global.clone()]), vec![global]);
}
