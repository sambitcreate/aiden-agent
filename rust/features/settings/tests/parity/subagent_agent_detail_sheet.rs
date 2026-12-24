//! port-of: renderer/components/settings/subagent-agent-detail-sheet.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, AgentSource, SubagentAgentItem, SubagentAgentsListView, SubagentMemoryEditAction,
    SubagentMemoryEntry, SubagentMemoryView, SubagentRefinementProposal, SubagentRefinementRevision,
    SubagentRefinementView, agents_page,
};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};

use crate::has_text;

fn reviewer_list() -> SubagentAgentsListView {
    SubagentAgentsListView {
        enabled: true,
        trust_store_error: None,
        agents: vec![SubagentAgentItem {
            id: "builtin:reviewer".to_owned(),
            source: AgentSource::Builtin,
            name: "reviewer".to_owned(),
            base_role: "reviewer".to_owned(),
            description: "Adversarial read-only reviewer.".to_owned(),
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
        }],
    }
}

fn make_memory_view(entries: Vec<SubagentMemoryEntry>) -> SubagentMemoryView {
    let joined = entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n§\n");
    SubagentMemoryView {
        enabled: true,
        agent_name: "reviewer".to_owned(),
        scope_key: "user".to_owned(),
        readable: true,
        unreadable_reason: None,
        used_bytes: joined.len(),
        max_bytes: 16_384,
        used_lines: if joined.is_empty() { 0 } else { joined.lines().count() },
        max_lines: 200,
        max_entries: 80,
        entries,
    }
}

fn mount_detail(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(agents_page(s, &look))
    }
    Harness::mount(host, view, (960.0, 2600.0), false)
}

/// ts: opens Agent detail sheet with MemoryCardIcon, adds/edits/deletes/clears memory, and suggests/applies/rolls back refinement overlay
#[test]
fn opens_agent_detail_sheet_adds_clears_memory_and_suggests_applies_rolls_back_refinement() {
    let mut host = FakeSettingsHost::new(SettingsSection::Subagents);
    host.subagent_agents = reviewer_list();
    host.subagent_memory = make_memory_view(vec![SubagentMemoryEntry {
        id: "1111111111111111".to_owned(),
        text: "Always check IPC sender validation.".to_owned(),
    }]);
    host.subagent_refinement = SubagentRefinementView {
        enabled: true,
        agent_name: "reviewer".to_owned(),
        scope_key: "user".to_owned(),
        readable: true,
        unreadable_reason: None,
        active_text: Some("- Check IPC guards first.".to_owned()),
        active_revision_id: Some("rev-0001".to_owned()),
        revisions: vec![SubagentRefinementRevision {
            revision_id: "rev-0001".to_owned(),
            created_at: 1_700_000_000_000,
            summary: "Initial overlay".to_owned(),
            char_count: 25,
        }],
        recent_run_count: 3,
        max_chars: 2_000,
    };
    host.subagent_refinement_proposal = Some(SubagentRefinementProposal {
        agent_name: "reviewer".to_owned(),
        scope_key: "user".to_owned(),
        current_text: Some("- Check IPC guards first.".to_owned()),
        proposed_text: "- Check IPC guards first.\n- Verify O_NOFOLLOW on profile reads.".to_owned(),
        rationale: "Recent reviews caught symlink risks on disk reads.".to_owned(),
        run_count: 3,
        model_label: "anthropic/claude-sonnet-4".to_owned(),
    });

    let mut h = mount_detail(host);

    // Open detail sheet from agent row.
    let open_btn = h.by_role("button", "Memory & refinements").expect("Memory & refinements button");
    h.click_node(&open_btn);

    // Verify memory entry & progressbar load.
    assert!(has_text(&h, "Always check IPC sender validation."));
    assert!(h.by_role("progressbar", "Agent memory byte usage").is_some());

    // Add a new memory note.
    let input = h.by_name("New memory note").expect("New memory note input");
    h.click_node(&input);
    h.type_text("Verify exact key guards on IPC.");
    let add_btn = h.by_role("button", "Add note").expect("Add note button");
    h.click_node(&add_btn);
    assert!(has_text(&h, "Verify exact key guards on IPC."));

    // Clear memory opens destructive AlertDialog before invoking clear IPC.
    let clear_trigger = h.by_role("button", "Clear memory…").expect("Clear memory… button");
    h.click_node(&clear_trigger);
    let confirm_clear = h.by_role("button", "Clear memory").expect("Confirm Clear memory button");
    h.click_node(&confirm_clear);
    assert!(has_text(&h, "No saved notes yet"));
    assert!(h.state().subagent_memory_edits.iter().any(|(_, _, a)| matches!(a, SubagentMemoryEditAction::Clear)));

    // Suggest refinement from recent runs -> review before/after diff -> Apply -> Rollback.
    let suggest_btn = h.by_role("button", "Suggest refinement from recent runs…").expect("Suggest refinement button");
    h.click_node(&suggest_btn);
    assert!(has_text(&h, "Review diff before applying"));
    assert!(has_text(&h, "Before (active overlay)"));
    assert!(has_text(&h, "After (proposed overlay)"));

    h.update(|_, tx| tx.scroll_into_view("agent-refinement-apply"));
    let apply_btn = h.by_role("button", "Apply").expect("Apply button");
    h.click_node(&apply_btn);
    assert_eq!(h.state().subagent_refinement_applies.len(), 1);

    h.update(|_, tx| tx.scroll_into_view("agent-rev-rollback-rev-0001"));
    let rollback_btn = h.by_role("button", "Rollback").expect("Rollback button");
    h.click_node(&rollback_btn);
    assert_eq!(h.state().subagent_refinement_rollbacks.len(), 1);
}

/// ts: exposes Clear overlay recovery button when stored refinement metadata is unreadable
#[test]
fn exposes_clear_overlay_recovery_button_when_stored_refinement_metadata_is_unreadable() {
    let mut host = FakeSettingsHost::new(SettingsSection::Subagents);
    host.subagent_agents = reviewer_list();
    host.subagent_memory = make_memory_view(Vec::new());
    host.subagent_refinement = SubagentRefinementView {
        enabled: true,
        agent_name: "reviewer".to_owned(),
        scope_key: "user".to_owned(),
        readable: false,
        unreadable_reason: Some("Refinement metadata file is corrupted.".to_owned()),
        active_text: None,
        active_revision_id: None,
        revisions: Vec::new(),
        recent_run_count: 0,
        max_chars: 2_000,
    };

    let mut h = mount_detail(host);
    let open_btn = h.by_role("button", "Memory & refinements").expect("Memory & refinements button");
    h.click_node(&open_btn);

    assert!(has_text(&h, "Refinement metadata file is corrupted."));
    h.update(|_, tx| tx.scroll_into_view("agent-refinement-clear"));
    let clear_overlay_btn = h.by_role("button", "Clear overlay").expect("Clear overlay button");
    h.click_node(&clear_overlay_btn);
    assert_eq!(h.state().subagent_refinement_clears.len(), 1);
}
