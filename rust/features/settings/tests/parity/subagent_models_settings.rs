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
                capabilities: Vec::new(),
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
                capabilities: Vec::new(),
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
                capabilities: Vec::new(),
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

/// rust-only: a case main had until v0.75.0, "renders Defaults, built-in Roles, approved custom agents (excluding unapproved), Allowed models, and collapsed Advanced"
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

fn is_open(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "expanded")
}

/// The fold's row as a screen reader names it: title and summary.
fn row_name(h: &Harness<FakeSettingsHost>, key: &str) -> String {
    h.by_key(key).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// ts: renders Defaults expanded and folds Role and agent overrides, Allowed models, and Advanced by default
#[test]
fn renders_defaults_expanded_and_folds_the_other_groups_by_default() {
    let h = mount_models(json!({}));
    assert!(has_text(&h, "Defaults"));
    assert!(row_name(&h, "subagent-models-roles").contains("Using defaults"));
    for key in ["subagent-models-roles", "subagent-models-allowed", "subagent-models-advanced"] {
        assert!(!is_open(&h, key), "{key}");
    }
    for name in ["Scout", "Planner", "Reviewer", "Implementer", "security-auditor"] {
        assert!(has_text(&h, name), "{name}");
    }
    assert!(!has_text(&h, "unapproved-agent"));
}

/// ts: auto-expands Role and agent overrides and Allowed models with dynamic summaries when non-default values exist
#[test]
fn auto_expands_role_and_agent_overrides_and_allowed_models_with_dynamic_summaries() {
    let h = mount_models(json!({
        "subagentModels": {
            "roles": {
                "scout": { "model": "anthropic/claude-haiku-4", "locked": true },
                "reviewer": { "effort": "high" }
            },
            "modelScope": { "mode": "selected", "patterns": ["anthropic/claude-*", "inherit"], "strict": true }
        }
    }));
    assert!(is_open(&h, "subagent-models-roles"));
    assert!(row_name(&h, "subagent-models-roles").contains("2 overrides · 1 locked"));
    assert!(is_open(&h, "subagent-models-allowed"));
    assert!(
        row_name(&h, "subagent-models-allowed").contains("Only matching patterns · 2 patterns · Strict mode"),
        "{}",
        row_name(&h, "subagent-models-allowed")
    );
}

/// A group that opened by itself stays open when a change inside it ends the reason
/// (`SettingsDisclosure`'s own open state), so the next choice is still under the pointer.
#[test]
fn a_group_that_opened_by_itself_stays_open_once_its_reason_is_gone() {
    let mut h = mount_models(json!({
        "subagentModels": { "modelScope": { "mode": "selected", "patterns": ["inherit"] }, "autoResumeOnReopen": false }
    }));
    assert!(h.click("subagent-scope-all"));
    h.settle();
    assert!(is_open(&h, "subagent-models-allowed"));
    let resume = h.by_role("switch", "Auto-resume interrupted workflows on reopen").expect("Auto-resume switch");
    h.click_node(&resume);
    h.settle();
    assert_eq!(h.state().subagent_models_saves.last(), Some(&None), "nothing is overridden any more");
    assert!(is_open(&h, "subagent-models-advanced"));
}

/// The allowed-models cards are one `RadioGroup`: arrows choose, and the chosen card saves nothing.
#[test]
fn the_allowed_models_cards_take_the_arrow_keys_and_save_only_a_change() {
    let mut h = mount_models(json!({}));
    assert!(h.click("subagent-models-allowed"));
    h.settle();
    assert!(h.click("subagent-scope-all"));
    assert!(h.state().subagent_models_saves.is_empty());
    h.focus("subagent-scope-all");
    h.press("ArrowDown");
    h.settle();
    assert_eq!(h.state().subagent_models_saves, [Some(json!({ "modelScope": { "mode": "selected" } }))]);
    assert_eq!(h.focused().as_deref(), Some("subagent-scope-selected"));
}

/// ts: opens InfoHint tooltips for model lock, allowed model patterns, and strict mode
#[test]
fn opens_info_hint_tooltips_for_model_lock_allowed_model_patterns_and_strict_mode() {
    let mut h = mount_models(json!({}));
    for (fold, topic, says) in [
        ("subagent-models-roles", "model lock", "overriding"),
        ("subagent-models-allowed", "allowed model patterns", "slider"),
        ("subagent-models-allowed", "strict mode", "silent fallback"),
    ] {
        if !is_open(&h, fold) {
            assert!(h.click(fold));
            h.settle();
        }
        let hint = h.by_role("button", &format!("About {topic}")).unwrap_or_else(|| panic!("About {topic}"));
        h.focus(hint.key());
        h.press("Enter");
        h.settle();
        let tip = h.all_by_role("tooltip").iter().map(|tip| crate::text_under(&h, tip)).collect::<String>();
        assert!(tip.contains(says), "{topic}: {tip}");
        h.press("Escape");
        h.settle();
        assert!(h.all_by_role("tooltip").is_empty(), "{topic}");
    }
}

/// ts: counts only approved custom agent overrides in the role summary
#[test]
fn counts_only_approved_custom_agent_overrides_in_the_role_summary() {
    let h = mount_models(json!({
        "subagentModels": {
            "customAgents": {
                "security-auditor": { "model": "anthropic/claude-haiku-4", "locked": true },
                "unapproved-agent": { "model": "openai/gpt-4.1-mini" },
                "revoked-agent": { "effort": "high" }
            }
        }
    }));
    assert!(is_open(&h, "subagent-models-roles"));
    assert!(row_name(&h, "subagent-models-roles").contains("1 override · 1 locked"));
    assert!(!has_text(&h, "unapproved-agent"));
    assert!(!has_text(&h, "revoked-agent"));
}

/// ts: auto-expands Advanced when verification is off, auto-resume is off, or response aliases exist
#[test]
fn auto_expands_advanced_when_verification_is_off_auto_resume_is_off_or_response_aliases_exist() {
    for (models, says) in [
        (json!({ "verifyResponseModel": false }), "Verification off"),
        (json!({ "autoResumeOnReopen": false }), "Auto-resume off"),
        (
            json!({ "modelResponseAliases": { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] } }),
            "1 alias rule",
        ),
    ] {
        let h = mount_models(json!({ "subagentModels": models }));
        assert!(is_open(&h, "subagent-models-advanced"), "{says}");
        assert!(row_name(&h, "subagent-models-advanced").contains(says), "{says}");
        if says == "1 alias rule" {
            assert!(has_text(&h, "anthropic/claude-sonnet-4 → claude-sonnet-4-20250514"));
        }
    }
}

/// ts: surfaces inline pattern and alias errors in their disclosure summaries when collapsed
#[test]
fn surfaces_inline_pattern_and_alias_errors_in_their_disclosure_summaries_when_collapsed() {
    let mut h = mount_models(json!({}));
    assert!(h.click("subagent-models-allowed"));
    let only = h.by_role("radio", "Only matching patterns").expect("the radio");
    h.click_node(&only);
    h.settle();
    let add = h.by_role("button", "Add pattern").expect("Add pattern");
    h.click_node(&add);
    let refused = "Enter a pattern such as anthropic/claude-*, inherit, or slider.";
    assert!(has_text(&h, refused));
    if is_open(&h, "subagent-models-allowed") {
        assert!(h.click("subagent-models-allowed"));
    }
    h.settle();
    assert!(!is_open(&h, "subagent-models-allowed"));
    assert!(row_name(&h, "subagent-models-allowed").contains(refused));

    assert!(h.click("subagent-models-advanced"));
    h.settle();
    let key_input = h.by_name("Requested provider/model").expect("the key field");
    h.click_node(&key_input);
    h.type_text("bad-key");
    let add = h.by_role("button", "Add alias").expect("Add alias");
    h.click_node(&add);
    assert!(h.click("subagent-models-advanced"));
    h.settle();
    assert!(!is_open(&h, "subagent-models-advanced"));
    assert!(row_name(&h, "subagent-models-advanced").contains("Use provider/model for the requested model key"));
}

/// rust-only: a change that does not save stays in the page's banner until Retry, and Undo takes back only the field
/// it belongs to
#[test]
fn a_failed_change_waits_for_retry_and_undo_leaves_other_fields_alone() {
    let mut h = mount_models(json!({ "subagentModels": { "autoResumeOnReopen": false } }));
    let auto_resume = "Auto-resume interrupted workflows on reopen";
    let press = |h: &mut Harness<FakeSettingsHost>, name: &str| {
        let switch = h.by_role("switch", name).expect(name);
        h.click_node(&switch);
        h.settle();
    };
    h.update(|s, _| s.fail_subagent_save = Some("disk full".to_owned()));
    press(&mut h, auto_resume);
    assert!(crate::has_text(&h, "disk full"));
    h.update(|s, _| s.fail_subagent_save = None);
    assert!(h.click("settings-save-banner-subagent-models-retry"));
    h.settle();
    assert!(!crate::has_text(&h, "disk full"));
    assert_eq!(h.state().subagent_models_saves.len(), 1);

    h.update(|s, _| {
        let models = serde_json::json!({ "subagentModels": { "allowCostlierModels": true } });
        s.set_stored(Value::from(models).as_object().cloned().expect("an object"));
        aiden_feature_settings::subagents::undo_from_toast(s);
    });
    assert_eq!(
        h.state().subagent_models_saves.last(),
        Some(&Some(json!({ "allowCostlierModels": true, "autoResumeOnReopen": false }))),
    );
}
