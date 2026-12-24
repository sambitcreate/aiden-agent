//! `aiden_propose_skill`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bots::skills::{BotSkillDraft, bot_skill_file};
use aiden_chat_orchestration::app_tools::skill::{FileScope, SkillDraft, SkillProposePort};
use aiden_skills::discovery::parse_skill_md;

use super::super::host::Host;

/// Skill files, in the workspace's folder and in Aiden's own.
pub struct SkillPort {
    pub host: Arc<Host>,
    pub folder: Option<PathBuf>,
}

impl SkillProposePort for SkillPort {
    fn render(&self, draft: &SkillDraft) -> Result<String, String> {
        let content = bot_skill_file(&BotSkillDraft {
            name: draft.name.clone(),
            description: draft.description.clone(),
            instructions: draft.instructions.clone(),
        });
        let description = draft.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let same = parse_skill_md(&content).is_some_and(|read| {
            read.frontmatter.name.as_deref() == Some(&draft.name)
                && read.frontmatter.description.unwrap_or_default() == description
                && read.body == draft.instructions
        });
        same.then_some(content).ok_or_else(|| {
            "Skill frontmatter did not round-trip cleanly. Remove unusual characters from name or description."
                .to_owned()
        })
    }

    fn exists(&self, scope: FileScope, name: &str) -> Result<bool, String> {
        let root = match scope {
            FileScope::Global => Some(self.host.config_dir.clone()),
            FileScope::Workspace => self.folder.as_deref().map(|folder: &Path| folder.join(".aiden")),
        };
        Ok(Host::exists(root.as_deref(), &format!("skills/{name}/SKILL.md")))
    }
}
