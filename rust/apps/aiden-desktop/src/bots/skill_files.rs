//! The skills on this computer as a Bot's inventory lists them (`discoverSkillCandidates` in
//! `bot-capability-services-main.ts`). They come from the same discovery as the skill registry: a
//! Bot's grant names a skill by the registry's identity, and a turn refuses all of the Bot's skills
//! when one of them has another.

use std::collections::HashMap;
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

/// The skill names in use for a Bot and where each comes from (`botSkillNameSources`). A skill of
/// this computer hides one of the same name in the Bot's own folder.
pub(super) fn name_sources(
    home: Option<&Path>,
    config_dir: &Path,
    bot_home: &Path,
    configured: impl Iterator<Item = String>,
) -> HashMap<String, String> {
    let of = |root: Option<&Path>, source: &str| {
        let mut found = discover(home, config_dir, root);
        found.retain(|skill| skill.source == source);
        found.into_iter().map(|skill| (skill.name, skill.source))
    };
    let mut sources: HashMap<String, String> = of(Some(bot_home), "workspace").collect();
    sources.extend(of(None, "global"));
    sources.extend(configured.map(|name| (name, "configured".to_owned())));
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files and the ids that main's `discoverSkillCandidates` gave them (see
    /// `bot_skill_grants_from_electron.rs` in aiden-bots).
    #[test]
    fn skill_files_have_the_identity_that_electron_gave_them() {
        let main = include_str!("../../../../crates/aiden-bots/tests/fixtures/electron-skill-grants.json");
        let main: serde_json::Value = serde_json::from_str(main).expect("main's fixture");
        let root = tempfile::tempdir().expect("a temporary folder");
        let root = std::fs::canonicalize(root.path()).expect("its real path");
        for (file, text) in main["files"].as_object().expect("the files") {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("a skill folder");
            std::fs::write(file, text.as_str().expect("its text")).expect("a skill file");
        }
        let (home, bot) = (root.join("home"), root.join("bot"));
        let moved = |id: &serde_json::Value, from: &str, to: &Path| {
            id.as_str().expect("an id").replace(main[from].as_str().expect("a folder"), &to.display().to_string())
        };
        for (list, folder) in [("global", None), ("withBotHome", Some(bot.as_path()))] {
            let expected: Vec<String> = main["discovered"][list]
                .as_array()
                .expect("a list")
                .iter()
                .map(|skill| {
                    let id = moved(&skill["id"], "botHome", &bot);
                    moved(&serde_json::Value::String(id), "home", &home)
                })
                .collect();
            let found = discover(Some(&home), &home.join(".aiden"), folder);
            assert_eq!(found.into_iter().map(|skill| skill.id).collect::<Vec<_>>(), expected, "{list}");
        }
    }

    #[test]
    fn a_skill_of_this_computer_hides_a_bots_own_of_the_same_name() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let (home, config, bot_home) =
            (root.path().join("home"), root.path().join("home/.aiden"), root.path().join("bot"));
        let skill = |folder: &Path, name: &str| {
            let folder = folder.join("skills").join(name);
            std::fs::create_dir_all(&folder).expect("a skill folder");
            let text = format!("---\nname: {name}\ndescription: Test\n---\nDo it.\n");
            std::fs::write(folder.join("SKILL.md"), text).expect("a skill file");
        };
        for name in ["both", "own", "everywhere"] {
            skill(&bot_home.join(".aiden"), name);
        }
        for name in ["both", "everywhere", "global"] {
            skill(&config, name);
        }
        let configured = ["everywhere".to_owned()].into_iter();
        let sources = name_sources(Some(&home), &config, &bot_home, configured);
        let source = |name: &str| sources.get(name).map(String::as_str);
        assert_eq!(source("both"), Some("global"), "the Bot may not change a skill it does not run");
        assert_eq!(source("own"), Some("workspace"));
        assert_eq!(source("global"), Some("global"));
        assert_eq!(source("everywhere"), Some("configured"));
    }
}
