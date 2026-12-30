//! `main/services/skill-tools.ts`: one model-facing `skill` tool for every skill, and the Pi
//! resource projection of a snapshot.
//!
//! A skill the model may not load (a user-only skill, or one a Bot was not granted) is never in the
//! tool's list, whatever name the model sends. Tool execution returns the instructions the snapshot
//! captured at discovery time; it never re-reads the file, so a directory swapped for a symlink after
//! discovery cannot leak its contents.

use std::path::Path;
use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::harness_contributions::SkillResource;
use aiden_json::{JsString, Object, Value};
use aiden_shared::js;
use async_trait::async_trait;

use crate::core::{SKILL_TOOL_NAME, SkillRegistryCandidate};
use crate::registry::{RegisteredSkill, SkillRegistrySnapshot, find_skill_by_name, model_invocable_skills};

pub use crate::core::SKILL_TOOL_NAME as TOOL_NAME;

/// Whether Skills is switched on right now (`isEnabled`).
#[async_trait]
pub trait SkillsEnabledGate: Send + Sync {
    /// The global Skills switch.
    async fn is_enabled(&self) -> bool;
}

/// The default gate: always on.
pub struct AlwaysEnabled;

#[async_trait]
impl SkillsEnabledGate for AlwaysEnabled {
    async fn is_enabled(&self) -> bool {
        true
    }
}

/// A gate over an `AtomicBool` (desktop and server hosts update it from Settings → Skills).
pub struct ToggleGate(pub std::sync::atomic::AtomicBool);

impl ToggleGate {
    /// A gate with `initial`.
    pub fn new(initial: bool) -> Self {
        Self(std::sync::atomic::AtomicBool::new(initial))
    }

    /// Flip the gate.
    pub fn set(&self, enabled: bool) {
        self.0.store(enabled, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl SkillsEnabledGate for ToggleGate {
    async fn is_enabled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// `dirnameEnvPath`: POSIX/Windows dirname with a trailing separator trimmed.
pub fn dirname_env_path(path: &str) -> String {
    let mut end = path.len();
    while end > 0 && path.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    let normalized = &path[..end];
    match normalized.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(index) => normalized[..index].to_owned(),
    }
}

/// `skillContent`: instructions, plus the base directory when the skill came from a file.
pub fn skill_content(skill: &RegisteredSkill) -> String {
    let Some(path) = skill.candidate.path.as_deref() else {
        return skill.candidate.instructions.clone();
    };
    let base = dirname_env_path(path);
    [
        format!("<skill_content name=\"{}\">", skill.candidate.name.replace('"', "&quot;")),
        skill.candidate.instructions.clone(),
        String::new(),
        format!("Base directory for this skill: {base}"),
        "Relative paths in this skill (e.g., scripts/, reference/) are relative to this base directory.".to_owned(),
        "</skill_content>".to_owned(),
    ]
    .join("\n")
}

/// The `skill` tool's parameter schema.
fn skill_parameters() -> Value {
    let mut name = Object::new();
    name.insert("type", Value::from("string"));
    name.insert("minLength", Value::Number(1.0));
    name.insert("maxLength", Value::Number(256.0));
    let mut properties = Object::new();
    properties.insert("name", Value::Object(name));
    let mut schema = Object::new();
    schema.insert("type", Value::from("object"));
    schema.insert("properties", Value::Object(properties));
    schema.insert("required", Value::Array(vec![Value::from("name")]));
    Value::Object(schema)
}

/// `makeSkillTool`: one tool for every skill the model may load.
pub struct SkillTool {
    skills: Vec<RegisteredSkill>,
    gate: Arc<dyn SkillsEnabledGate>,
    parameters: Value,
}

impl SkillTool {
    /// A tool over `skills`, gated by `gate`.
    pub fn new(skills: Vec<RegisteredSkill>, gate: Arc<dyn SkillsEnabledGate>) -> Self {
        Self { skills, gate, parameters: skill_parameters() }
    }

    /// The skills this tool was built with.
    pub fn skills(&self) -> &[RegisteredSkill] {
        &self.skills
    }
}

#[async_trait]
impl AgentTool for SkillTool {
    fn name(&self) -> &str {
        SKILL_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Load skill"
    }

    fn description(&self) -> &str {
        "Load a skill's detailed instructions before doing a task it covers. Pass a name from <available_skills> in the system prompt."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<aiden_tools::seam::ReplayPolicy> {
        Some(aiden_tools::seam::ReplayPolicy::Safe)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if !self.gate.is_enabled().await {
            return Err(ToolFailure("Skills are disabled in Settings → Skills & Connectors → Skills.".to_owned()));
        }
        let requested = arguments.get("name").and_then(Value::as_str).unwrap_or("");
        let skill = find_skill_by_name(&self.skills, requested, RegisteredSkill::name, |skill| skill.tool_key.as_str());
        let Some(skill) = skill else {
            let names: Vec<&str> = self.skills.iter().take(40).map(RegisteredSkill::name).collect();
            let label = js::slice_to(&JsString::from(requested), 80);
            return Err(ToolFailure(format!(
                "No skill named \"{label}\" is available here. Available: {}.",
                names.join(", ")
            )));
        };
        if skill.candidate.model_invocable == Some(false) {
            return Err(ToolFailure("This skill does not allow model invocation.".to_owned()));
        }
        Ok(AgentToolResult::text(skill_content(&skill)))
    }
}

/// `makeSkillTool`.
pub fn make_skill_tool(skills: Vec<RegisteredSkill>, gate: Arc<dyn SkillsEnabledGate>) -> SkillTool {
    SkillTool::new(skills, gate)
}

/// `buildSkillTools`: the `skill` tool when at least one skill may be loaded by the model, else none.
pub fn build_skill_tools(
    snapshot: &SkillRegistrySnapshot,
    allow_workspace_skills: bool,
    gate: Arc<dyn SkillsEnabledGate>,
) -> Vec<Arc<dyn AgentTool>> {
    let skills = model_invocable_skills(snapshot, allow_workspace_skills);
    if skills.is_empty() {
        return Vec::new();
    }
    vec![Arc::new(SkillTool::new(skills, gate))]
}

/// `piResourcesForSkillSnapshot`: the file-backed, model-invocable skills as Pi resources.
///
/// Configured database skills keep their existing leased invocation path until Pi supports
/// in-memory resource locations, so only skills with a real `SKILL.md` are projected.
pub fn pi_resources_for_skill_snapshot(snapshot: Option<&SkillRegistrySnapshot>) -> Vec<SkillResource> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    snapshot
        .available
        .iter()
        .filter(|skill| skill.candidate.model_invocable != Some(false) && skill.candidate.path.is_some())
        .map(|skill| SkillResource {
            name: skill.candidate.name.clone(),
            description: skill.candidate.description.clone(),
            content: skill.candidate.instructions.clone(),
            file_path: skill.candidate.path.clone().unwrap_or_default(),
            disable_model_invocation: false,
        })
        .collect()
}

/// The absolute `SKILL.md` path's parent, when the path has one.
pub fn skill_base_dir(candidate: &SkillRegistryCandidate) -> Option<&Path> {
    candidate.path.as_deref().and_then(|path| Path::new(path).parent())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirname_matches_node_for_common_paths() {
        assert_eq!(dirname_env_path("/private/skill/SKILL.md"), "/private/skill");
        assert_eq!(dirname_env_path("/SKILL.md"), "/");
        assert_eq!(dirname_env_path("SKILL.md"), ".");
        assert_eq!(dirname_env_path("/private/skill/"), "/private");
    }
}
