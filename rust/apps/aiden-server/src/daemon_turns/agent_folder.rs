//! Where `aiden serve` and the `aiden` commands keep their data.

use std::path::PathBuf;

use aiden_core::EnvSnapshot;

/// Resolves the CLI agent directory, honoring `AIDEN_CODING_AGENT_DIR` over `HOME`. A `~` in front is
/// the home folder also where no shell filled it in (`expandTildePath`).
pub fn resolve_cli_agent_dir(env: &EnvSnapshot) -> PathBuf {
    let home = PathBuf::from(env.get("HOME").filter(|s| !s.is_empty()).unwrap_or("."));
    match env.get("AIDEN_CODING_AGENT_DIR").filter(|s| !s.is_empty()) {
        Some("~") => home,
        Some(dir) => match dir.strip_prefix("~/") {
            Some(below_home) => home.join(below_home),
            None => PathBuf::from(dir),
        },
        None => home.join(".aiden").join("agent"),
    }
}
