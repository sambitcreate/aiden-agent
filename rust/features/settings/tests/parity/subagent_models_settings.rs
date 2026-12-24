//! port-of: renderer/components/settings/subagent-models-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, AgentSource, SubagentAgentItem, SubagentAgentsListView, models_page,
};
use aiden_json::{Value, json};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};

use crate::{has_text, states};

fn agents_list() -> SubagentAgentsListView {
    SubagentAgentsListView {
        enabled: true,
        trust_store_error: None,
        agents: vec![
            SubagentAgentItem {
                id: "builtin:scout".to_owned(),
                source: AgentSource::Builtin,
                name: "scout".to_owned(),
                base_role: "scout".to_owned(),
                description: "Read-only investigator.".to_owned(),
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
                memory_enabled: false,
                prompt_body: None,
                error: None,
            },
            SubagentAgentItem {
                id: "project:ws-1:security-auditor.md".to_owned(),
                source: AgentSource::Project,
                name: "security-auditor".to_owned(),
                base_role: "reviewer".to_owned(),
                description: "Audits auth paths.".to_owned(),
                status: AgentApprovalStatus::Approved,
                shadows_builtin: false,
                relative_path: Some("security-auditor.md".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                workspace_name: Some("Core".to_owned()),
                workspace_root: None,
                digest: None,
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                memory_enabled: false,
                prompt_body: None,
                error: None,
            },
            SubagentAgentItem {
                id: "project:ws-1:unapproved-agent.md".to_owned(),
                source: AgentSource::Project,
                name: "unapproved-agent".to_owned(),
                base_role: "scout".to_owned(),
                description: "Waiting approval.".to_owned(),
                status: AgentApprovalStatus::WaitingForApproval,
                shadows_builtin: false,
                relative_path: Some("unapproved-agent.md".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                workspace_name: Some("Core".to_owned()),
                workspace_root: None,
                digest: None,
                max_turns: None,
                default_context: None,
                model: None,
                effort: None,
                tools: Vec::new(),
                memory_enabled: false,
                prompt_body: None,
                error: None,
            },
        ],
    }
}

fn mount_models(initial_settings: Value) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::SubagentModels).with_settings(&initial_settings);
    host.subagent_agents = agents_list();
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(models_page(s, &look))
    }
    Harness::mount(host, view, (960.0, 2600.0), false)
}

/// ts: renders Defaults, built-in Roles, approved custom agents (excluding unapproved), Allowed models, and collapsed Advanced
#[test]
fn renders_defaults_builtin_roles_approved_custom_agents_allowed_models_and_collapsed_advanced() {
    let mut h = mount_models(json!({}));
    assert!(has_text(&h, "Defaults"));
    // #1131: Role and agent overrides, Allowed models, and Advanced start folded when unconfigured.
    assert!(!states(&h, "subagent-models-roles").iter().any(|s| s == "expanded"));
    assert!(!states(&h, "subagent-models-allowed").iter().any(|s| s == "expanded"));
    assert!(!states(&h, "subagent-models-advanced").iter().any(|s| s == "expanded"));
    assert!(h.by_key("subagent-alias-key").is_none());

    assert!(h.click("subagent-models-roles"));
    assert!(h.click("subagent-models-allowed"));
    h.settle();
    assert!(has_text(&h, "security-auditor"));
    assert!(has_text(&h, "Scout"));
    assert!(has_text(&h, "Planner"));
    assert!(has_text(&h, "Reviewer"));
    assert!(has_text(&h, "Implementer"));
    assert!(!has_text(&h, "unapproved-agent"));
    assert!(has_text(&h, "Allowed models"));
    assert!(has_text(&h, "All connected models"));
    assert!(has_text(&h, "Only matching patterns"));
    assert!(has_text(&h, "Strict mode"));
    assert!(h.by_label("Advanced").is_some());
}

/// ts: edits modelScope patterns, strict mode, and Advanced response-model verification + aliases via settings:setSubagentModels
#[test]
fn edits_model_scope_patterns_strict_mode_and_advanced_response_model_verification_and_aliases() {
    let mut h = mount_models(json!({}));
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        let _ = h.snap_to(std::path::Path::new(dir).join("settings-subagent-models-light.png"));
    }
    assert!(h.click("subagent-models-roles"));
    assert!(h.click("subagent-models-allowed"));
    h.settle();
    assert!(has_text(&h, "security-auditor"));

    // Select "Only matching patterns" radio option.
    let selected_radio = h.by_role("radio", "Only matching patterns").expect("Only matching patterns radio");
    h.click_node(&selected_radio);
    assert_eq!(h.state().subagent_models_saves.len(), 1);
    assert_eq!(h.state().subagent_models_saves[0], Some(json!({ "modelScope": { "mode": "selected" } })));

    // Add glob pattern + quick-add inherit + slider.
    let pattern_input = h.by_key("subagent-pattern-input").expect("Allowed model pattern input");
    h.click_node(&pattern_input);
    h.type_text("anthropic/claude-*");
    let add_pattern_btn = h.by_role("button", "Add pattern").expect("Add pattern button");
    h.click_node(&add_pattern_btn);
    assert_eq!(h.state().subagent_models_saves.len(), 2);
    assert_eq!(
        h.state().subagent_models_saves[1],
        Some(json!({ "modelScope": { "mode": "selected", "patterns": ["anthropic/claude-*"] } }))
    );

    let inherit_btn = h.by_role("button", "+ inherit").expect("+ inherit button");
    h.click_node(&inherit_btn);
    assert_eq!(h.state().subagent_models_saves.len(), 3);
    assert_eq!(
        h.state().subagent_models_saves[2],
        Some(json!({ "modelScope": { "mode": "selected", "patterns": ["anthropic/claude-*", "inherit"] } }))
    );

    h.settle();
    let slider_btn = h.by_role("button", "+ slider").expect("+ slider button");
    h.click_node(&slider_btn);
    assert_eq!(h.state().subagent_models_saves.len(), 4);
    assert_eq!(
        h.state().subagent_models_saves[3],
        Some(json!({ "modelScope": { "mode": "selected", "patterns": ["anthropic/claude-*", "inherit", "slider"] } }))
    );

    // Toggle Strict mode on.
    let strict_switch = h.by_role("switch", "Strict mode").expect("Strict mode switch");
    h.click_node(&strict_switch);
    assert_eq!(h.state().subagent_models_saves.len(), 5);
    assert_eq!(
        h.state().subagent_models_saves[4],
        Some(json!({
            "modelScope": {
                "mode": "selected",
                "patterns": ["anthropic/claude-*", "inherit", "slider"],
                "strict": true
            }
        }))
    );

    // Expand Advanced disclosure (`fireEvent.click(getByText("Advanced"))`), reject wildcard
    // alias, then add exact alias.
    let adv_text = h.by_label("Advanced").expect("Advanced disclosure text");
    h.click_node(&adv_text);
    let key_input = h.by_name("Requested provider/model").expect("Requested provider/model input");
    h.click_node(&key_input);
    h.type_text("anthropic/claude-sonnet-4");
    let value_input = h.by_name("Expected response model ID").expect("Expected response model ID input");
    h.click_node(&value_input);
    h.type_text("claude-*");
    let add_alias_btn = h.by_role("button", "Add alias").expect("Add alias button");
    h.click_node(&add_alias_btn);
    assert!(has_text(&h, "without wildcards"));
    assert_eq!(h.state().subagent_models_saves.len(), 5);

    // `fireEvent.change(valueInput, "claude-sonnet-4-20250514")`: the failed add kept both inputs.
    let value_input = h.by_name("Expected response model ID").expect("Expected response model ID input");
    h.click_node(&value_input);
    h.press("cmd+a");
    h.type_text("claude-sonnet-4-20250514");
    let add_alias_btn = h.by_role("button", "Add alias").expect("Add alias button");
    h.click_node(&add_alias_btn);
    assert_eq!(h.state().subagent_models_saves.len(), 6);
    assert_eq!(
        h.state().subagent_models_saves[5],
        Some(json!({
            "modelScope": {
                "mode": "selected",
                "patterns": ["anthropic/claude-*", "inherit", "slider"],
                "strict": true
            },
            "modelResponseAliases": {
                "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"]
            }
        }))
    );

    // Never calls generic settings:set or models.dev catalog refresh.
    assert!(h.state().settings_saves.is_empty());
    // `providers:refreshModelsDev` has no `SettingsHost` channel: the page's model choices come
    // only from the local `approval_model_choices` list, so no catalog refresh can be issued.
}

/// ts: preserves maxEffort across saves in Settings → Subagents → Models & Scope (#181-1)
#[test]
fn preserves_max_effort_across_saves_in_models_and_scope() {
    let mut h = mount_models(json!({
        "subagentModels": {
            "maxEffort": "medium",
            "defaultModel": "anthropic/claude-haiku-4"
        }
    }));
    assert!(h.click("subagent-models-roles"));
    assert!(h.click("subagent-models-allowed"));
    h.settle();
    assert!(has_text(&h, "security-auditor"));

    let strict_switch = h.by_role("switch", "Strict mode").expect("Strict mode switch");
    h.click_node(&strict_switch);
    assert_eq!(h.state().subagent_models_saves.len(), 1);
    assert_eq!(
        h.state().subagent_models_saves[0],
        Some(json!({
            "defaultModel": "anthropic/claude-haiku-4",
            "maxEffort": "medium",
            "modelScope": { "mode": "all", "strict": true }
        }))
    );
}

/// ts: Auto-resume interrupted workflows on reopen defaults on and persists false when toggled off (Slice D3)
#[test]
fn auto_resume_interrupted_workflows_on_reopen_defaults_on_and_persists_false_when_toggled_off() {
    let mut h = mount_models(json!({}));
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        let _ = h.snap_to(std::path::Path::new(dir).join("settings-subagent-models-light.png"));
    }
    assert!(has_text(&h, "security-auditor"));

    let adv_text = h.by_label("Advanced").expect("Advanced disclosure text");
    h.click_node(&adv_text);
    let toggle = h.by_role("switch", "Auto-resume interrupted workflows on reopen").expect("Auto-resume switch");
    assert!(states(&h, toggle.key()).iter().any(|s| s == "checked"));

    h.click_node(&toggle);
    assert_eq!(h.state().subagent_models_saves.len(), 1);
    assert_eq!(h.state().subagent_models_saves[0], Some(json!({ "autoResumeOnReopen": false })));
    // `providers:refreshModelsDev`: no `SettingsHost` channel exists (see above).
}
