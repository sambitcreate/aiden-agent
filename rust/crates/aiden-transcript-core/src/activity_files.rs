//! Which activity lines name a workspace file a person can open (`activity-feed.tsx`,
//! `sanitizeWorkspaceRelativePath`, `actionableFileTarget`, `actionableProducedFilePath`).

use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep};

use crate::steps::ActivityLine;

/// Tools whose file is still there when the step is done: not `delete_file`.
const ACTIONABLE_FILE_TOOLS: [&str; 4] = ["read_file", "write_file", "edit_file", "move_file"];

/// `value` as a clean path inside the workspace. `None` for an absolute path, a home path, a
/// Windows drive, a control character, or anything that climbs out with `..`.
#[must_use]
pub fn sanitize_workspace_relative_path(value: &str) -> Option<String> {
    let portable = value.replace('\\', "/");
    let cleaned = portable.trim_matches(crate::js::is_space);
    let drive = matches!(cleaned.as_bytes(), [letter, b':', b'/', ..] if letter.is_ascii_alphabetic());
    if cleaned.is_empty() || cleaned.starts_with(['/', '~']) || drive || cleaned.chars().any(|c| c.is_ascii_control()) {
        return None;
    }
    let segments: Vec<&str> = cleaned.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    (!segments.is_empty() && !segments.contains(&"..")).then(|| segments.join("/"))
}

/// A step that started and whose tool leaves its file in place.
fn file_step(step: &AgentStep) -> Option<&AgentToolStep> {
    let AgentStep::Tool(tool) = step else { return None };
    (tool.status != AgentStepStatus::Pending && ACTIONABLE_FILE_TOOLS.contains(&tool.tool_name.as_str()))
        .then_some(tool)
}

/// The file `line` names as what the step worked on.
#[must_use]
pub fn actionable_file_target(step: &AgentStep, line: &ActivityLine) -> Option<String> {
    let target = file_step(step)?.target.as_deref()?;
    (line.object.as_deref() == Some(target)).then(|| sanitize_workspace_relative_path(target))?
}

/// The file the step made or changed (its badge).
#[must_use]
pub fn actionable_produced_file_path(step: &AgentStep) -> Option<String> {
    let path = file_step(step)?.extra.get("producedFile")?.get("relativePath")?.as_str()?;
    sanitize_workspace_relative_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clean_paths_inside_the_workspace_are_kept() {
        let kept = [
            ("src/app.ts", "src/app.ts"),
            (" ./src//app.ts ", "src/app.ts"),
            ("docs\\notes.md", "docs/notes.md"),
            ("a..b/c", "a..b/c"),
            ("naïve/日本.txt", "naïve/日本.txt"),
        ];
        for (value, path) in kept {
            assert_eq!(sanitize_workspace_relative_path(value).as_deref(), Some(path), "{value:?}");
        }
        for value in [
            "",
            "  ",
            ".",
            "/etc/passwd",
            "~/x",
            "..",
            "../x",
            "a/../../x",
            "a\\..\\x",
            "C:\\x",
            "c:/x",
            "a\nb",
            "a\u{7f}b",
            "\\\\server\\x",
        ] {
            assert_eq!(sanitize_workspace_relative_path(value), None, "{value:?}");
        }
    }
}
