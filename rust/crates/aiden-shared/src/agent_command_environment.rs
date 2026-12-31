//! `main/services/agent-command-environment.ts`: the environment of the programs Aiden starts, and of
//! the shell commands an agent runs.

use std::collections::BTreeMap;

/// An environment as name and value.
pub type Environment = BTreeMap<String, String>;

/// `NON_INTERACTIVE_SHELL_ENV`: what a command reads that nobody can answer. No pager, editor or
/// credential prompt makes it wait, and no colors or progress bars fill its output. A terminal, where
/// the person types, does not get them.
pub const NON_INTERACTIVE_SHELL_ENV: [(&str, &str); 13] = [
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("COLORTERM", ""),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GH_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_EDITOR", "false"),
    ("GIT_SEQUENCE_EDITOR", "false"),
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("CARGO_TERM_PROGRESS_WHEN", "never"),
    ("PIP_NO_INPUT", "1"),
    ("PIP_PROGRESS_BAR", "off"),
];

/// `agentCommandEnvironment`: GUI launches on macOS often inherit launchd's short `PATH`, so the
/// usual tool folders are appended when missing.
pub fn agent_command_environment(mut env: Environment, macos: bool) -> Environment {
    if !macos {
        return env;
    }
    let mut candidates = Vec::new();
    if let Some(home) = env.get("HOME").filter(|home| home.starts_with('/')) {
        candidates.push(format!("{}/.local/bin", home.trim_end_matches('/')));
    }
    candidates.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(str::to_owned));
    let path = env.entry("PATH".to_owned()).or_insert_with(|| "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
    let missing: Vec<String> =
        candidates.into_iter().filter(|candidate| !path.split(':').any(|entry| entry == candidate)).collect();
    for folder in missing {
        path.push(':');
        path.push_str(&folder);
    }
    env
}

/// `env` without Aiden's own credentials (`AIDEN_*` names with KEY, SECRET, TOKEN, PASSWORD or
/// CREDENTIAL, in any case): they authorize only Aiden. Tooling credentials such as `GH_TOKEN` stay.
#[must_use]
pub fn without_aiden_credentials(mut env: Environment) -> Environment {
    env.retain(|name, _| {
        let upper = name.to_uppercase();
        !(upper.starts_with("AIDEN_")
            && ["KEY", "SECRET", "TOKEN", "PASSWORD", "CREDENTIAL"].iter().any(|word| upper.contains(word)))
    });
    env
}

/// [`NON_INTERACTIVE_SHELL_ENV`] in the place of what `env` says: the person's own settings are made
/// for a terminal. A command can still set each of them for itself.
#[must_use]
pub fn with_non_interactive_defaults(mut env: Environment) -> Environment {
    env.extend(NON_INTERACTIVE_SHELL_ENV.map(|(name, value)| (name.to_owned(), value.to_owned())));
    env
}

/// `agentShellCommandEnvironment`: the environment of a shell command that an agent runs.
pub fn agent_shell_command_environment(parent: Environment, macos: bool) -> Environment {
    with_non_interactive_defaults(without_aiden_credentials(agent_command_environment(parent, macos)))
}
