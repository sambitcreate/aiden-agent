//! `aiden_propose_skill` (`skill-propose-tool.ts`): a reviewed `SKILL.md`.

use std::sync::Arc;

use aiden_app_proposals::{DetailRow, ProposalKind, ScopeInput};
use aiden_json::{Value, json};
use aiden_subagents::agent_memory::scan_memory_text;
use aiden_tools::seam::ToolSpec;

use super::{Call, Declaration, Outcome, ProposalTurn, answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_propose_skill";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "Propose creating or updating a workspace or global Agent Skill (SKILL.md) with 1-click live reload.";

const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;

/// Where a file is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileScope {
    /// `<workspace>/.aiden`.
    Workspace,
    /// `~/.aiden`.
    Global,
}

impl FileScope {
    /// The stored `scope`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Global => "global",
        }
    }
}

/// A checked skill.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct SkillDraft {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// What the tool needs from the app.
pub trait SkillProposePort: Send + Sync {
    /// The whole `SKILL.md`, refused when reading it back gives anything else.
    fn render(&self, draft: &SkillDraft) -> Result<String, String>;
    /// Whether the card would replace a skill.
    fn exists(&self, scope: FileScope, name: &str) -> Result<bool, String>;
}

/// A lowercase name of 1–48 letters, digits and inner dashes.
pub fn is_file_slug(name: &str) -> bool {
    let bytes = name.as_bytes();
    let plain = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=48).contains(&bytes.len())
        && bytes.iter().all(|b| plain(b) || *b == b'-')
        && bytes.first().is_some_and(plain)
        && bytes.last().is_some_and(plain)
}

/// `validateSkillProposalDraft`. Checked when the card is made and again when it is applied.
pub fn check_skill(name: &str, description: &str, instructions: &str) -> Result<SkillDraft, String> {
    let draft = SkillDraft {
        name: name.trim().to_lowercase(),
        description: description.trim().to_owned(),
        instructions: instructions.trim().to_owned(),
    };
    if !is_file_slug(&draft.name) {
        return Err(format!("Skill name must be 1–48 lowercase letters, digits, or dashes (got \"{name}\")."));
    }
    if !(1..=MAX_DESCRIPTION_CHARS).contains(&draft.description.chars().count()) {
        return Err(format!("Skill description must be 1–{MAX_DESCRIPTION_CHARS} characters."));
    }
    if draft.instructions.is_empty() {
        return Err("Skill instructions cannot be empty.".to_owned());
    }
    let bytes = draft.instructions.len();
    if bytes > MAX_INSTRUCTIONS_BYTES {
        return Err(format!("Skill instructions exceed the 16 KiB limit ({} KiB).", bytes.div_ceil(1024)));
    }
    for text in [&draft.description, &draft.instructions] {
        if let Some(threat) = scan_memory_text(text) {
            return Err(format!("Skill text was blocked by safety scan: {}.", threat.as_str()));
        }
    }
    Ok(draft)
}

fn run(call: &Call<'_>, turn: &ProposalTurn, folder: bool, port: &dyn SkillProposePort) -> Outcome {
    turn.can_present()?;
    let field = |name: &str| call.text(name).unwrap_or_default();
    let draft = check_skill(field("name"), field("description"), field("instructions"))?;
    let content = port.render(&draft)?;
    let name = draft.name.as_str();
    let global = json!({ "scope": "global", "name": name, "content": content });
    let workspace = turn
        .workspace_id()
        .filter(|_| folder)
        .map(|id| json!({ "scope": "workspace", "workspaceId": id, "name": name, "content": content }));
    let asked = call.text("scope");
    if asked == Some("workspace") && workspace.is_none() {
        return Err("Workspace-scoped skills require an active folder workspace.".to_owned());
    }
    let default = if asked == Some("global") || workspace.is_none() { FileScope::Global } else { FileScope::Workspace };

    let mut warnings = Vec::new();
    if workspace.is_some() && port.exists(FileScope::Workspace, name)? {
        warnings.push(format!("Replaces the skill \"{name}\" already in this workspace."));
    }
    if port.exists(FileScope::Global, name)? {
        warnings.push(format!("Replaces the global skill \"{name}\" already saved."));
    }
    call.check()?;

    let mut details =
        vec![DetailRow::mono("Skill name", name), DetailRow::new("Description", draft.description.as_str())];
    if workspace.is_none() {
        details.push(DetailRow::mono("Target", format!("~/.aiden/skills/{name}/SKILL.md")));
    }
    details.push(DetailRow::block("Instructions", draft.instructions.as_str()));

    let payload: &Value = match (&workspace, default) {
        (Some(workspace), FileScope::Workspace) => workspace,
        _ => &global,
    };
    let mut card = turn.draft(
        ProposalKind::SkillPropose,
        format!("Save Skill: {name}"),
        format!("Save \"{name}\" and reload Aiden's skill catalog immediately."),
        payload.clone(),
    );
    if let Some(workspace) = workspace {
        let label = turn
            .workspace_name()
            .map_or("This workspace (.aiden/skills)".to_owned(), |workspace| format!("Only {workspace}"));
        card.scope_options = vec![
            ScopeInput {
                description: Some(format!("Saves to <workspace>/.aiden/skills/{name}/SKILL.md")),
                ..ScopeInput::new("workspace", &label, workspace)
            },
            ScopeInput {
                description: Some(format!("Available in all workspaces (~/.aiden/skills/{name}/SKILL.md).")),
                ..ScopeInput::new("global", "Global (~/.aiden/skills)", global)
            },
        ];
        card.default_scope_id = Some(default.as_str().to_owned());
    }
    card.details = details;
    card.warnings = warnings;
    card.approve_label = Some("Save Skill".to_owned());
    let view = turn.present(card)?;
    Ok(answer(&json!({
        "status": "proposal_shown",
        "proposalId": view.id,
        "name": name,
        "defaultScope": default.as_str(),
    })))
}

/// `createAidenProposeSkillTool`; `folder` says whether the workspace has one.
pub fn aiden_propose_skill_tool(turn: Arc<ProposalTurn>, folder: bool, port: Arc<dyn SkillProposePort>) -> ToolSpec {
    let parameters = schema::exact(
        &[
            ("name", schema::text(1, 64)),
            ("description", schema::text(1, 300)),
            ("instructions", schema::text(1, 20_000)),
        ],
        &[("scope", schema::one_of(&["workspace", "global"]))],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Propose Agent Skill",
            description: "Propose creating or updating an Agent Skill (`SKILL.md`) in this workspace or globally (`~/.aiden/skills/`) via a 1-click approval card. Hot-reloads immediately into Aiden's skill registry on approval.".to_owned(),
            parameters,
            cancelled: "Skill proposal was cancelled.",
        },
        move |call| run(call, &turn, folder, &*port),
    )
}
