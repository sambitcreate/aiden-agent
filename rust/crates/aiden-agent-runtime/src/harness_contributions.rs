//! Runtime contribution snapshots, prompt ordering (cache-stable before volatile memory),
//! and durable section patch detection (`main/services/pi-agent-runtime-harness.ts`).

use std::collections::BTreeSet;
use std::sync::Arc;

use aiden_agent_core::{AgentError, AgentMessage, AgentTool};
use aiden_json::{Object, Value};

/// A skill resource contributed to a runtime snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillResource {
    /// Skill name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Markdown content.
    pub content: String,
    /// Absolute path to `SKILL.md`.
    pub file_path: String,
    /// When true, omitted from the model prompt listing.
    pub disable_model_invocation: bool,
}

/// A prompt template resource contributed to a runtime snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateResource {
    /// Template name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Template text.
    pub content: String,
}

/// Resources snapshotted with a runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeResourceSnapshot {
    /// Skills.
    pub skills: Vec<SkillResource>,
    /// Prompt templates.
    pub prompt_templates: Vec<PromptTemplateResource>,
}

/// One extension's prompt, tool, and resource contribution to a runtime snapshot.
#[derive(Clone)]
pub struct ExtensionContribution {
    /// Stable id (`^[a-z][a-z0-9._-]{0,63}$`).
    pub id: String,
    /// Cache-stable system prompt contribution.
    pub system_prompt: Option<String>,
    /// Volatile per-turn prompt data appended after every cache-stable prompt/skill block.
    pub volatile_system_prompt: Option<String>,
    /// Tools contributed by this extension.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Resources contributed by this extension.
    pub resources: RuntimeResourceSnapshot,
}

impl ExtensionContribution {
    /// A minimal contribution with an id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            system_prompt: None,
            volatile_system_prompt: None,
            tools: Vec::new(),
            resources: RuntimeResourceSnapshot::default(),
        }
    }
}

/// `PiRuntimeContributionSnapshot`.
#[derive(Clone)]
pub struct RuntimeContributionSnapshot {
    /// Monotonic revision.
    pub revision: u64,
    /// Contributions.
    pub contributions: Vec<ExtensionContribution>,
    /// Composed system prompt (base -> extension prompts -> skills -> volatile tail).
    pub system_prompt: String,
    /// Composed tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Composed resources.
    pub resources: RuntimeResourceSnapshot,
}

fn escape_xml(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// `formatSkillsForSystemPrompt`: identical to `@aiden/pi-legacy-harness`.
pub fn format_skills_for_system_prompt(skills: &[SkillResource]) -> String {
    let visible: Vec<&SkillResource> = skills.iter().filter(|s| !s.disable_model_invocation).collect();
    if visible.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "The following skills provide specialized instructions for specific tasks.".to_owned(),
        "Read the full skill file when the task matches its description.".to_owned(),
        "When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.".to_owned(),
        String::new(),
        "<available_skills>".to_owned(),
    ];
    for skill in visible {
        lines.push("  <skill>".to_owned());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!("    <description>{}</description>", escape_xml(&skill.description)));
        lines.push(format!("    <location>{}</location>", escape_xml(&skill.file_path)));
        lines.push("  </skill>".to_owned());
    }
    lines.push("</available_skills>".to_owned());
    lines.join("\n")
}

/// The skills listing extensions contribute to the composed system prompt.
pub fn extension_skills_prompt(contributions: &[ExtensionContribution]) -> String {
    let skills: Vec<SkillResource> = contributions.iter().flat_map(|c| c.resources.skills.clone()).collect();
    format_skills_for_system_prompt(&skills)
}

/// The frozen-state tail extensions append to the composed system prompt, after every
/// cache-stable part. Empty when no extension has one.
pub fn extension_volatile_system_prompt(contributions: &[ExtensionContribution]) -> String {
    contributions
        .iter()
        .filter_map(|c| c.volatile_system_prompt.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `composeSystemPrompt`: base -> static contributions -> skills -> volatile memory tail.
pub fn compose_system_prompt(base_prompt: &str, contributions: &[ExtensionContribution]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !base_prompt.is_empty() {
        parts.push(base_prompt.to_owned());
    }
    for c in contributions {
        if let Some(prompt) = c.system_prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(prompt.to_owned());
        }
    }
    let skills = extension_skills_prompt(contributions);
    if !skills.is_empty() {
        parts.push(skills);
    }
    let volatile = extension_volatile_system_prompt(contributions);
    if !volatile.is_empty() {
        parts.push(volatile);
    }
    parts.join("\n\n")
}

fn is_valid_extension_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_contributions(contributions: &[ExtensionContribution]) -> Result<(), AgentError> {
    let mut ids = BTreeSet::new();
    for c in contributions {
        let id = c.id.trim();
        if !is_valid_extension_id(id) || !ids.insert(id.to_owned()) {
            return Err(AgentError::new("Pi runtime extension identities must be unique and non-empty."));
        }
    }
    Ok(())
}

/// `resolvePiAgentRuntimeContributionSnapshot`.
pub fn resolve_runtime_contribution_snapshot(
    base_prompt: &str,
    base_tools: &[Arc<dyn AgentTool>],
    base_resources: &RuntimeResourceSnapshot,
    contributions: &[ExtensionContribution],
    revision: u64,
) -> Result<RuntimeContributionSnapshot, AgentError> {
    validate_contributions(contributions)?;
    let mut tools = Vec::with_capacity(base_tools.len());
    let mut tool_names = BTreeSet::new();
    for tool in base_tools.iter().chain(contributions.iter().flat_map(|c| c.tools.iter())) {
        let name = tool.name();
        if name.is_empty() || !tool_names.insert(name.to_owned()) {
            let label = if name.is_empty() { "<empty>" } else { name };
            return Err(AgentError::new(format!("Pi runtime tool name is missing or duplicated: {label}.")));
        }
        tools.push(tool.clone());
    }
    let mut skills = base_resources.skills.clone();
    let mut prompt_templates = base_resources.prompt_templates.clone();
    for c in contributions {
        skills.extend(c.resources.skills.iter().cloned());
        prompt_templates.extend(c.resources.prompt_templates.iter().cloned());
    }
    let mut skill_names = BTreeSet::new();
    for skill in &skills {
        if skill.name.trim().is_empty() || !skill_names.insert(skill.name.clone()) {
            return Err(AgentError::new(format!("Pi runtime skill name is missing or duplicated: {}.", skill.name)));
        }
    }
    let mut template_names = BTreeSet::new();
    for template in &prompt_templates {
        if template.name.trim().is_empty() || !template_names.insert(template.name.clone()) {
            return Err(AgentError::new(format!(
                "Pi runtime prompt template name is missing or duplicated: {}.",
                template.name
            )));
        }
    }
    let system_prompt = compose_system_prompt(base_prompt, contributions);
    Ok(RuntimeContributionSnapshot {
        revision,
        contributions: contributions.to_vec(),
        system_prompt,
        tools,
        resources: RuntimeResourceSnapshot { skills, prompt_templates },
    })
}

fn durable_sections_fingerprint(message: &AgentMessage, keys: &[String]) -> Option<String> {
    let AgentMessage::System(system) = message else {
        return None;
    };
    let sections: &Object = system.sections.as_ref()?;
    if !keys.iter().any(|key| sections.contains_key(key)) {
        return None;
    }
    let fp = aiden_json::json!([system.timestamp, Value::Object(sections.clone())]);
    Some(aiden_json::to_string(&fp))
}

/// `newDurableSectionMessages`: system messages in `next` that carry one of `keys` as a section
/// and were not already in `previous`.
pub fn new_durable_section_messages(
    previous: &[AgentMessage],
    next: &[AgentMessage],
    keys: &[String],
) -> Vec<AgentMessage> {
    if keys.is_empty() {
        return Vec::new();
    }
    let mut seen: BTreeSet<String> = previous.iter().filter_map(|m| durable_sections_fingerprint(m, keys)).collect();
    let mut added = Vec::new();
    for message in next {
        let Some(key) = durable_sections_fingerprint(message, keys) else {
            continue;
        };
        if seen.insert(key) {
            added.push(message.clone());
        }
    }
    added
}
