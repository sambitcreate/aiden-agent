//! port-of: main/services/skill-tools.test.ts

use std::fs;
use std::sync::Arc;

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_json::{Object, Value};
use aiden_skills::core::{SkillRegistryCandidate, SkillSource};
use aiden_skills::registry::RegisteredSkill;
use aiden_skills::tool::*;
use regex::Regex;

fn registered(name: &str, instructions: &str, source: SkillSource, path: Option<&str>) -> RegisteredSkill {
    let mut candidate = SkillRegistryCandidate::new(
        format!("{}:{name}", source.as_str()),
        name,
        format!("{name} help"),
        instructions,
        source,
        true,
    );
    candidate.path = path.map(str::to_owned);
    RegisteredSkill {
        candidate,
        available: true,
        unavailable_reason: None,
        workspace_off: false,
        invocation_id: format!("sk1_{}", "a".repeat(43)),
        tool_key: format!("skill_{}", name.to_lowercase()),
    }
}

async fn execute(tool: &SkillTool, name: Option<&str>) -> Result<String, String> {
    let mut args = Object::new();
    if let Some(name) = name {
        args.insert("name", Value::from(name));
    }
    tool.execute("test", args, CancelSignal::new(), ToolUpdates::new())
        .await
        .map(|result| result.first_text().unwrap_or_default().to_owned())
        .map_err(|error| error.0)
}

/// ts: skill tool execution does not traverse a directory replaced after discovery
#[cfg(unix)]
#[test]
fn skill_tool_execution_does_not_traverse_a_directory_replaced_after_discovery() {
    use std::os::unix::fs::symlink;
    let root = tempfile::Builder::new().prefix("aiden-skill-tool-").tempdir().unwrap();
    let original = root.path().join("skill");
    let moved = root.path().join("skill-moved");
    let outside = root.path().join("outside");
    fs::create_dir_all(&original).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("CANARY_SECRET_NAME.txt"), "secret").unwrap();
    let skill_md = original.join("SKILL.md");
    fs::write(&skill_md, "snapshotted").unwrap();
    let tool = make_skill_tool(
        vec![registered(
            "Safe skill",
            "snapshotted instructions",
            SkillSource::Workspace,
            Some(&skill_md.to_string_lossy()),
        )],
        Arc::new(AlwaysEnabled),
    );
    fs::rename(&original, &moved).unwrap();
    symlink(&outside, &original).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let text = runtime.block_on(execute(&tool, Some("Safe skill"))).unwrap();
    assert!(Regex::new("snapshotted instructions").unwrap().is_match(&text));
    assert!(!Regex::new("CANARY_SECRET_NAME").unwrap().is_match(&text));
}

/// ts: a skill tool created before global disable refuses to return its instructions
#[test]
fn a_skill_tool_created_before_global_disable_refuses_to_return_its_instructions() {
    let gate = Arc::new(ToggleGate::new(true));
    let tool = make_skill_tool(
        vec![registered("Review", "PRIVATE_SKILL_INSTRUCTIONS", SkillSource::Configured, None)],
        gate.clone(),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let first = runtime.block_on(execute(&tool, Some("Review"))).unwrap();
    assert!(Regex::new("PRIVATE_SKILL_INSTRUCTIONS").unwrap().is_match(&first));
    gate.set(false);
    let error = runtime.block_on(execute(&tool, Some("Review"))).unwrap_err();
    assert!(Regex::new("Skills are disabled").unwrap().is_match(&error));
}

/// ts: direct model execution cannot load a user-only skill body
#[test]
fn direct_model_execution_cannot_load_a_user_only_skill_body() {
    let mut skill = registered("User only", "SECRET_BODY", SkillSource::Global, None);
    skill.candidate.model_invocable = Some(false);
    let tool = make_skill_tool(vec![skill], Arc::new(AlwaysEnabled));
    assert!(!tool.description().contains("SECRET_BODY"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let error = runtime.block_on(execute(&tool, Some("User only"))).unwrap_err();
    assert!(Regex::new("does not allow model invocation").unwrap().is_match(&error));
}

/// ts: the skill tool loads a listed skill by its name in any case, and nothing it was not built with
#[test]
fn the_skill_tool_loads_a_listed_skill_by_its_name_in_any_case_and_nothing_it_was_not_built_with() {
    let skill = |name: &str, instructions: &str| registered(name, instructions, SkillSource::Global, None);
    // A Bot granted only "Notes" gets a tool built from that one skill.
    let tool = make_skill_tool(vec![skill("Notes", "NOTES_BODY")], Arc::new(AlwaysEnabled));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert!(runtime.block_on(execute(&tool, Some("notes"))).unwrap().contains("NOTES_BODY"));
    assert!(runtime.block_on(execute(&tool, Some(" Notes "))).unwrap().contains("NOTES_BODY"));
    let missing = runtime.block_on(execute(&tool, Some("Mail"))).unwrap_err();
    assert_eq!(missing, "No skill named \"Mail\" is available here. Available: Notes.");
    let empty = runtime.block_on(execute(&tool, None)).unwrap_err();
    assert!(empty.starts_with("No skill named \"\""), "{empty}");
    // A listed name wins over another skill's internal key, whatever the order.
    let mut shadow = skill("skill_notes", "SHADOW_BODY");
    shadow.tool_key = "skill_skill_notes".to_owned();
    for skills in
        [vec![skill("Notes", "NOTES_BODY"), shadow.clone()], vec![shadow.clone(), skill("Notes", "NOTES_BODY")]]
    {
        let tool = make_skill_tool(skills, Arc::new(AlwaysEnabled));
        assert!(runtime.block_on(execute(&tool, Some("skill_notes"))).unwrap().contains("SHADOW_BODY"));
    }
}
