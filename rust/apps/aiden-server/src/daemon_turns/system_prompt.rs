//! What every workspace chat is told first: Pi's `buildSystemPromptSections` as Aiden brands it
//! (`packages/cli/scripts/patch-branding.mjs`). Its `docs` section is left out: it names Pi's own
//! documentation files, which this server does not ship.

use std::path::Path;

/// The sections before the AGENTS.md instructions, for a chat that works in `cwd`.
pub(super) fn workspace_prompt(cwd: &Path) -> String {
    let cwd = cwd.to_string_lossy();
    // `(none)`: Aiden's tools describe themselves in their declarations, not in the prompt.
    format!(
        "You are a coding assistant running inside Aiden, a coding agent harness. Help users inspect files, run commands, and modify code.\n\n\
         <tools>\n(none)\n\nAdditional tools may be available.\n</tools>\n\n\
         <rules>\n- Be concise in your responses\n- Show file paths clearly when working with files\n</rules>\n\n\
         <cwd>\n{cwd}\n</cwd>"
    )
}
