//! Child environment sanitizer for ACP agents (`main/services/acp/environment.ts`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_core::EnvSnapshot;
use aiden_git::env::agent_command_environment;
use aiden_git::executable::ExecPlatform;

const ALWAYS_STRIPPED: [&str; 6] = [
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ELECTRON_ENABLE_LOGGING",
    "NODE_OPTIONS",
    "NODE_CHANNEL_FD",
    "NODE_UNIQUE_ID",
];

const ALWAYS_STRIPPED_PREFIXES: [&str; 2] = ["AIDEN_", "VSCODE_"];

#[derive(Debug, Clone, Default)]
pub struct ChildEnvironmentOptions {
    pub strip: Vec<String>,
    pub set: BTreeMap<String, String>,
}

/// `buildChildEnvironment`.
pub fn build_child_environment(
    options: &ChildEnvironmentOptions,
    parent: &EnvSnapshot,
    platform: ExecPlatform,
) -> BTreeMap<String, String> {
    let inherited = agent_command_environment(parent, platform);
    let mut stripped: BTreeSet<String> = ALWAYS_STRIPPED.iter().map(|s| (*s).to_owned()).collect();
    for name in &options.strip {
        stripped.insert(name.to_ascii_uppercase());
    }
    let mut env = BTreeMap::new();
    for (name, value) in inherited {
        let upper = name.to_ascii_uppercase();
        if stripped.contains(&upper) {
            continue;
        }
        if ALWAYS_STRIPPED_PREFIXES.iter().any(|prefix| upper.starts_with(prefix)) {
            continue;
        }
        env.insert(name, value);
    }
    for (name, value) in &options.set {
        env.insert(name.clone(), value.clone());
    }
    env
}
