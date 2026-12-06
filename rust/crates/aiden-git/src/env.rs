//! The environment every Git command runs with (`gitEnvironment`, `agentCommandEnvironment`,
//! `gitCommandConfigEnvironment`), built from an injected snapshot rather than the process.

use std::collections::BTreeMap;

use aiden_core::EnvSnapshot;

use crate::error::{GitError, GitErrorCode};
use crate::executable::ExecPlatform;

/// `GIT_ROUTING_ENV`: variables that would point Git at another repository.
pub const GIT_ROUTING_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

/// At most this many per-command config entries.
pub const MAX_COMMAND_CONFIG_ENTRIES: usize = 32;

/// An environment as name → value.
pub type Environment = BTreeMap<String, String>;

/// `agentCommandEnvironment`: GUI launches on macOS often inherit launchd's short `PATH`, so the
/// usual tool folders are appended when missing.
pub fn agent_command_environment(parent: &EnvSnapshot, platform: ExecPlatform) -> Environment {
    let mut env: Environment = parent.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    if platform != ExecPlatform::Darwin {
        return env;
    }
    let mut candidates = Vec::new();
    if let Some(home) = parent.get("HOME").filter(|h| h.starts_with('/')) {
        candidates.push(format!("{}/.local/bin", home.trim_end_matches('/')));
    }
    candidates.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(str::to_owned));
    let inherited: Vec<String> =
        parent.get("PATH").unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin").split(':').map(str::to_owned).collect();
    let missing: Vec<String> = candidates.into_iter().filter(|c| !inherited.contains(c)).collect();
    env.insert("PATH".to_owned(), [inherited, missing].concat().join(":"));
    env
}

/// `agentShellCommandEnvironment`: the environment for shell commands the agent runs. Aiden's own
/// credentials (`AIDEN_*` names containing KEY, SECRET, TOKEN, PASSWORD or CREDENTIAL, any case)
/// authorize only Aiden, so they are withheld; tooling credentials such as `GH_TOKEN` stay.
pub fn agent_shell_command_environment(parent: &EnvSnapshot, platform: ExecPlatform) -> Environment {
    let mut env = agent_command_environment(parent, platform);
    env.retain(|name, _| {
        let upper = name.to_uppercase();
        !(upper.starts_with("AIDEN_")
            && ["KEY", "SECRET", "TOKEN", "PASSWORD", "CREDENTIAL"].iter().any(|word| upper.contains(word)))
    });
    env
}

fn is_config_key_var(name: &str) -> bool {
    ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"]
        .iter()
        .any(|prefix| name.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// `gitEnvironment`: no inherited routing or command config, optional locks only for mutations,
/// no prompts, C locale.
pub fn git_environment(parent: &EnvSnapshot, platform: ExecPlatform, mutation: bool) -> Environment {
    let mut env = agent_command_environment(parent, platform);
    env.retain(|name, _| {
        !GIT_ROUTING_ENV.contains(&name.as_str())
            && name != "GIT_CONFIG_COUNT"
            && name != "GIT_CONFIG_PARAMETERS"
            && !is_config_key_var(name)
    });
    env.insert("GIT_OPTIONAL_LOCKS".into(), if mutation { "1" } else { "0" }.into());
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert("LANG".into(), "C".into());
    env.insert("LC_ALL".into(), "C".into());
    env
}

fn is_config_key(key: &str) -> bool {
    let mut parts = key.split('.');
    let Some(first) = parts.next() else { return false };
    let section_ok = first.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && first.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let rest: Vec<&str> = parts.collect();
    section_ok
        && !rest.is_empty()
        && rest.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// `gitCommandConfigEnvironment` for `extraConfig`: `GIT_CONFIG_COUNT` and its key/value pairs.
pub fn git_command_config_environment(extra: &[(String, String)]) -> Result<Vec<(String, String)>, GitError> {
    for (key, value) in extra {
        if !is_config_key(key) || value.contains('\0') || value.contains('\n') {
            return Err(GitError::new(GitErrorCode::InvalidInput, "A per-command Git config entry is invalid."));
        }
    }
    if extra.is_empty() {
        return Ok(Vec::new());
    }
    if extra.len() > MAX_COMMAND_CONFIG_ENTRIES {
        return Err(GitError::new(GitErrorCode::InvalidInput, "Too many per-command Git config entries."));
    }
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), extra.len().to_string())];
    for (index, (key, value)) in extra.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key.clone()));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value.clone()));
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_and_inherited_config_never_reach_git() {
        let parent = EnvSnapshot::from_pairs([
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/me"),
            ("GIT_DIR", "/elsewhere/.git"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.pager"),
            ("GIT_CONFIG_VALUE_0", "evil"),
            ("GIT_CONFIG_KEY_X", "kept"),
        ]);
        let env = git_environment(&parent, ExecPlatform::Darwin, false);
        assert!(!env.contains_key("GIT_DIR") && !env.contains_key("GIT_CONFIG_COUNT"));
        assert!(!env.contains_key("GIT_CONFIG_KEY_0") && env.contains_key("GIT_CONFIG_KEY_X"));
        assert_eq!(env["GIT_OPTIONAL_LOCKS"], "0");
        assert_eq!(env["PATH"], "/usr/bin:/Users/me/.local/bin:/opt/homebrew/bin:/usr/local/bin:/opt/local/bin");
        assert_eq!(git_environment(&parent, ExecPlatform::Linux, true)["PATH"], "/usr/bin");
    }

    #[test]
    fn per_command_config_is_validated_and_bounded() {
        let ok = vec![("core.hooksPath".to_owned(), "/dev/null".to_owned())];
        assert_eq!(git_command_config_environment(&ok).map(|e| e.len()), Ok(3));
        for bad in [("core", "x"), ("1core.x", "x"), ("core.x", "a\nb"), ("core..x", "x")] {
            let entry = vec![(bad.0.to_owned(), bad.1.to_owned())];
            assert_eq!(git_command_config_environment(&entry).map_err(|e| e.code), Err(GitErrorCode::InvalidInput));
        }
        let many: Vec<_> = (0..33).map(|i| (format!("a.b{i}"), "v".to_owned())).collect();
        assert_eq!(
            git_command_config_environment(&many).map_err(|e| e.message),
            Err("Too many per-command Git config entries.".to_owned())
        );
    }
}
