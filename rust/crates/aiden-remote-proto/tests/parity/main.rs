//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod aiden_remote_operation_contract;
mod aiden_remote_protocol;
mod aiden_remote_protocol_v03;
mod aiden_remote_protocol_v04;
mod aiden_remote_protocol_v05;
mod app_proposals;
mod file_by_path;
mod push;
mod strict_json;

/// The contract fixture's sections of revisions 73 and later.
const SECTIONS_SINCE_73: [&str; 12] = [
    "agentWorktrees",
    "agentBackground",
    "agentControl",
    "agentQuestions",
    "agentAcceptance",
    "agentCustom",
    "agentUsage",
    "agentWatchdog",
    "agentWorkflows",
    "agentWorkflowResume",
    "seamlessSync",
    "appProposals",
];

/// Leaves the sections a fixture of revision 72 or older may carry.
fn remove_sections_since_73(fixture: &mut aiden_json::Value) {
    let fixture = fixture.as_object_mut().unwrap();
    for key in SECTIONS_SINCE_73 {
        fixture.remove(key);
    }
}
