//! port-of: renderer/components/settings/subagent-agents-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, AgentSource, ApproveCustomAgentRequest, RevokeCustomAgentRequest, SubagentAgentItem,
    SubagentAgentsListView, agents_page,
};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};

use crate::{has_text, text_under, texts};

fn digest_of(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn initial_list() -> SubagentAgentsListView {
    SubagentAgentsListView {
        enabled: true,
        trust_store_error: None,
        agents: vec![
            SubagentAgentItem {
                id: "builtin:scout".to_owned(),
                source: AgentSource::Builtin,
                name: "scout".to_owned(),
                base_role: "scout".to_owned(),
                description: "Read-only workspace investigator.".to_owned(),
                status: AgentApprovalStatus::Approved,
                shadows_builtin: false,
                relative_path: None,
                workspace_id: None,
                workspace_name: None,
                workspace_root: None,
                digest: None,
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                capabilities: Vec::new(),
                memory_enabled: false,
                prompt_body: None,
                error: None,
            },
            SubagentAgentItem {
                id: "user:user:scout.md".to_owned(),
                source: AgentSource::User,
                name: "scout".to_owned(),
                base_role: "scout".to_owned(),
                description: "Custom scout instructions.".to_owned(),
                status: AgentApprovalStatus::WaitingForApproval,
                shadows_builtin: true,
                relative_path: Some("scout.md".to_owned()),
                workspace_id: None,
                workspace_name: None,
                workspace_root: None,
                digest: Some(digest_of('b')),
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                capabilities: Vec::new(),
                memory_enabled: false,
                prompt_body: Some("Always list file paths with line numbers.".to_owned()),
                error: None,
            },
            SubagentAgentItem {
                id: "project:ws-shop:security-reviewer.md".to_owned(),
                source: AgentSource::Project,
                name: "security-reviewer".to_owned(),
                base_role: "reviewer".to_owned(),
                description: "Audits auth and IPC handlers.".to_owned(),
                status: AgentApprovalStatus::WaitingForApproval,
                shadows_builtin: false,
                relative_path: Some("security-reviewer.md".to_owned()),
                workspace_id: Some("ws-shop".to_owned()),
                workspace_name: Some("Shop".to_owned()),
                workspace_root: Some("/Users/ada/code/shop".to_owned()),
                digest: Some(digest_of('a')),
                max_turns: Some(5),
                default_context: None,
                model: None,
                effort: None,
                tools: vec!["read_file".to_owned(), "grep".to_owned()],
                capabilities: vec![("workspaceRead", true), ("shell", false)],
                memory_enabled: false,
                prompt_body: Some("Check every IPC handler for sender validation.".to_owned()),
                error: None,
            },
            SubagentAgentItem {
                id: "project:ws-shop:changed-agent.md".to_owned(),
                source: AgentSource::Project,
                name: "changed-agent".to_owned(),
                base_role: "planner".to_owned(),
                description: "Architecture planner.".to_owned(),
                status: AgentApprovalStatus::Changed,
                shadows_builtin: false,
                relative_path: Some("changed-agent.md".to_owned()),
                workspace_id: Some("ws-shop".to_owned()),
                workspace_name: Some("Shop".to_owned()),
                workspace_root: Some("/Users/ada/code/shop".to_owned()),
                digest: Some(digest_of('c')),
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                capabilities: Vec::new(),
                memory_enabled: false,
                prompt_body: Some("Draft step-by-step plans.".to_owned()),
                error: None,
            },
            SubagentAgentItem {
                id: "project:ws-shop:broken.md".to_owned(),
                source: AgentSource::Project,
                name: "broken".to_owned(),
                base_role: "scout".to_owned(),
                description: String::new(),
                status: AgentApprovalStatus::Invalid,
                shadows_builtin: false,
                relative_path: Some("broken.md".to_owned()),
                workspace_id: Some("ws-shop".to_owned()),
                workspace_name: Some("Shop".to_owned()),
                workspace_root: Some("/Users/ada/code/shop".to_owned()),
                digest: None,
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                capabilities: Vec::new(),
                memory_enabled: false,
                prompt_body: None,
                error: Some("Unknown frontmatter key \"systemPrompt\".".to_owned()),
            },
        ],
    }
}

fn mount_agents(list: SubagentAgentsListView) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Subagents);
    host.subagent_agents = list;
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(agents_page(s, &look))
    }
    Harness::mount(host, view, (960.0, 2400.0), false)
}

/// ts: renders built-in, user, and project custom agents with status badges and shadow indicator
#[test]
fn renders_builtin_user_and_project_custom_agents_with_status_badges_and_shadow_indicator() {
    let h = mount_agents(initial_list());
    // `screen.getByText(s)`: exactly one element whose whole text is `s`.
    let get_by_text = |s: &str| {
        let n = texts(&h).iter().filter(|t| t.as_str() == s).count();
        assert_eq!(n, 1, "getByText({s:?}) matched {n} elements");
    };
    get_by_text("security-reviewer");
    get_by_text("Built-in roles");
    get_by_text("User agents");
    get_by_text("Project agents · Shop");

    get_by_text("Built-in");
    get_by_text("Shadows built-in");
    let waiting_count = texts(&h).iter().filter(|t| t.as_str() == "Waiting for approval").count();
    assert_eq!(waiting_count, 2);
    get_by_text("Changed");
    get_by_text("Invalid");
    // `getByText(/Unknown frontmatter key "systemPrompt"/u)`: a regex, so a substring of one element.
    let n = texts(&h).iter().filter(|t| t.contains("Unknown frontmatter key \"systemPrompt\"")).count();
    assert_eq!(n, 1);
}

/// ts: review dialog displays exact frontmatter, prompt body, and SHA-256 digest and submits exact expectedDigest on approval and supports revocation
#[test]
fn review_dialog_displays_exact_frontmatter_prompt_body_and_sha256_digest_and_submits_exact_expected_digest_on_approval_and_supports_revocation()
 {
    let digest_project = digest_of('a');
    let mut h = mount_agents(initial_list());
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        let _ = h.snap_to(std::path::Path::new(dir).join("settings-subagent-agents-light.png"));
    }
    assert!(has_text(&h, "security-reviewer"));

    let review_buttons: Vec<_> = h
        .all_by_role("button")
        .into_iter()
        .filter(|b| b.name().is_some_and(|name| name.starts_with("Review & approve ")))
        .collect();
    assert_eq!(review_buttons.len(), 2);
    // Second Review & approve button belongs to project security-reviewer.
    h.click_node(&review_buttons[1]);

    let dialog = h.all_by_role("dialog").into_iter().next().expect("approval dialog opens");
    let dialog_text = text_under(&h, &dialog);
    assert!(dialog_text.contains("Approve \"security-reviewer\"?"), "dialog text: {dialog_text}");
    assert!(dialog_text.contains(&format!("sha256: {digest_project}")), "dialog text: {dialog_text}");
    // subagent-agents-settings.tsx:57-62.
    assert!(dialog_text.contains("capabilities: workspaceRead=true, shell=false"), "dialog text: {dialog_text}");
    assert!(dialog_text.contains("Check every IPC handler for sender validation."), "dialog text: {dialog_text}");

    let approve_btn = h.by_role("button", "Approve digest").expect("Approve digest button");
    h.click_node(&approve_btn);

    assert_eq!(h.state().subagent_agents_approvals.len(), 1);
    assert_eq!(
        h.state().subagent_agents_approvals[0],
        ApproveCustomAgentRequest {
            source: AgentSource::Project,
            workspace_id: Some("ws-shop".to_owned()),
            relative_path: "security-reviewer.md".to_owned(),
            expected_digest: digest_project.clone(),
        }
    );

    let revoke_btn = h.by_role("button", "Revoke security-reviewer").expect("Revoke button after approval");
    h.click_node(&revoke_btn);

    assert_eq!(h.state().subagent_agents_revocations.len(), 1);
    assert_eq!(
        h.state().subagent_agents_revocations[0],
        RevokeCustomAgentRequest {
            source: AgentSource::Project,
            workspace_id: Some("ws-shop".to_owned()),
            relative_path: "security-reviewer.md".to_owned(),
            digest: Some(digest_project),
        }
    );
}
