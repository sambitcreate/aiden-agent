//! port-of: main/services/subagents/subagent-custom-agents.test.ts
use super::subagent_settings::{agents_approve, agents_list, agents_revoke};
use crate::app::App;
use crate::launch::{bootstrap, launch_env, test_profile};
use aiden_core::{EnvSnapshot, Platform};
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, AgentSource, ApproveCustomAgentRequest, RevokeCustomAgentRequest,
};

const AGENT_MD: &str = "---\nname: security-reviewer\ndescription: Audits authentication and trust boundaries.\nbaseRole: reviewer\ncapabilities:\n  shell: false\n  workspaceRead: true\n---\n\nFocus strictly on authorization checks, input validation, and TOCTOU races.\n";

fn test_app(root: &std::path::Path) -> App {
    let paths = test_profile(root);
    bootstrap(&paths).expect("bootstrap profile");
    App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)))
}

/// ts: validates IPC arguments strictly and enforces requireSender on subagents:agents:* channels
///
/// The Rune settings host calls `agents_list` / `agents_approve` / `agents_revoke` in-process
/// with typed requests: there is no IPC sender to authorize and no JSON object that could
/// carry an unknown key, so those two TS rejections have no Rust input to exercise.
#[test]
fn validates_ipc_arguments_strictly_and_enforces_require_sender_on_subagents_agents_channels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = test_app(dir.path());

    let listed = agents_list(&app);
    assert_eq!(listed.agents.len(), 4);

    // Reject invalid digest, user+workspaceId mismatch, and project missing workspaceId.
    let approve = |source, workspace_id: Option<&str>, expected_digest: &str| ApproveCustomAgentRequest {
        source,
        relative_path: "a.md".to_owned(),
        expected_digest: expected_digest.to_owned(),
        workspace_id: workspace_id.map(str::to_owned),
    };
    assert!(agents_approve(&app, &approve(AgentSource::Project, None, &"a".repeat(64))).is_err());
    assert!(agents_approve(&app, &approve(AgentSource::User, Some("ws-1"), &"a".repeat(64))).is_err());
    assert!(agents_approve(&app, &approve(AgentSource::User, None, "not-a-sha256")).is_err());
}

#[test]
fn a_project_custom_agent_waits_for_digest_approval_reads_changed_after_an_edit_and_can_be_revoked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = test_app(dir.path());
    let workspace = app.workspaces.iter().find(|w| w.folder_path.is_some()).expect("a workspace with a folder");
    let workspace_id = workspace.id.clone();
    let agents_dir =
        std::path::PathBuf::from(workspace.folder_path.clone().expect("folder")).join(".aiden").join("agents");
    std::fs::create_dir_all(&agents_dir).expect("agents dir");
    let agent_file = agents_dir.join("security-reviewer.md");
    std::fs::write(&agent_file, AGENT_MD).expect("agent file");

    let custom = |app: &App| {
        let view = agents_list(app);
        assert_eq!(view.agents.iter().filter(|a| a.source == AgentSource::Builtin).count(), 4);
        view.agents.into_iter().find(|a| a.source == AgentSource::Project).expect("project agent listed")
    };
    let listed = custom(&app);
    assert_eq!(listed.name, "security-reviewer");
    assert_eq!(listed.base_role, "reviewer");
    assert_eq!(listed.id, format!("project:{workspace_id}:security-reviewer.md"));
    assert_eq!(listed.workspace_id.as_deref(), Some(workspace_id.as_str()));
    assert_eq!(listed.status, AgentApprovalStatus::WaitingForApproval);
    assert_eq!(listed.capabilities, [("workspaceRead", true), ("shell", false)]);
    let digest = listed.digest.clone().expect("digest");

    let approve = |source, workspace_id: Option<&str>, expected_digest: &str| ApproveCustomAgentRequest {
        source,
        relative_path: "security-reviewer.md".to_owned(),
        expected_digest: expected_digest.to_owned(),
        workspace_id: workspace_id.map(str::to_owned),
    };
    // The handler's strict argument checks reject before any disk work.
    for req in [
        approve(AgentSource::Project, None, &digest),
        approve(AgentSource::User, Some(&workspace_id), &digest),
        approve(AgentSource::Project, Some(&workspace_id), "not-a-sha256"),
    ] {
        assert_eq!(agents_approve(&app, &req), Err("Invalid custom subagent settings request.".to_owned()));
    }
    assert_eq!(
        agents_approve(&app, &approve(AgentSource::Project, Some("no-such-workspace"), &digest)),
        Err("Project custom agent approval requires a valid configured workspace.".to_owned())
    );
    // A stale digest is refused and leaves the agent waiting.
    assert!(agents_approve(&app, &approve(AgentSource::Project, Some(&workspace_id), &"a".repeat(64))).is_err());
    assert_eq!(custom(&app).status, AgentApprovalStatus::WaitingForApproval);

    agents_approve(&app, &approve(AgentSource::Project, Some(&workspace_id), &digest)).expect("approve");
    assert_eq!(custom(&app).status, AgentApprovalStatus::Approved);

    // Editing the file after approval reads as changed, not approved.
    std::fs::write(&agent_file, AGENT_MD.replace("TOCTOU races", "races")).expect("edit agent");
    assert_eq!(custom(&app).status, AgentApprovalStatus::Changed);
    std::fs::write(&agent_file, AGENT_MD).expect("restore agent");
    assert_eq!(custom(&app).status, AgentApprovalStatus::Approved);

    agents_revoke(
        &app,
        &RevokeCustomAgentRequest {
            source: AgentSource::Project,
            relative_path: "security-reviewer.md".to_owned(),
            digest: Some(digest),
            workspace_id: Some(workspace_id.clone()),
        },
    )
    .expect("revoke");
    assert_eq!(custom(&app).status, AgentApprovalStatus::WaitingForApproval);
}
