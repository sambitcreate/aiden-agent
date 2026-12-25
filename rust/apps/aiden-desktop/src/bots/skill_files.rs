//! The skills on this computer as a Bot's inventory lists them (`discoverSkillCandidates` in
//! `bot-capability-services-main.ts`). They come from the same discovery as the skill registry: a
//! Bot's grant names a skill by the registry's identity, and a turn refuses all of the Bot's skills
//! when one of them has another.

use std::path::{Path, PathBuf};

use aiden_bots::skill_inventory::DiscoveredSkillInput;

/// The global skills and, with `workspace_root`, the skills in that folder.
pub(super) fn discover(
    home: Option<&Path>,
    config_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<DiscoveredSkillInput> {
    let home = home.unwrap_or(config_dir);
    aiden_skills::discover_candidates(workspace_root, home, config_dir)
        .into_iter()
        .map(|skill| DiscoveredSkillInput {
            id: skill.id,
            name: skill.name,
            description: skill.description,
            instructions: skill.instructions,
            source: skill.source.as_str().to_owned(),
            path: skill.path,
            model_invocable: skill.model_invocable,
            user_invocable: skill.user_invocable,
        })
        .collect()
}

/// Every skill file a Bot may load: the global ones and those in the `bot_homes`.
pub(super) fn on_disk(home: Option<&Path>, config_dir: &Path, bot_homes: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = discover(home, config_dir, None);
    for bot_home in bot_homes {
        found.extend(discover(home, config_dir, Some(bot_home)));
    }
    let mut files: Vec<PathBuf> = found.into_iter().map(|skill| PathBuf::from(skill.path)).collect();
    files.sort();
    files.dedup();
    files
}
