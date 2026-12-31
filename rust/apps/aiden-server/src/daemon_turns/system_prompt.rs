//! What a chat is told first (`main/services/coding-harness-assembly.ts`), and which coding tools go
//! with it. What is the same for every chat comes first, so that a provider's prompt cache keeps it.
//!
//! port-of: main/services/chat-prompt-assembly.test.ts

use std::path::Path;

use aiden_pi_ai::types::Model;
use aiden_tools::coding::CodingToolsOptions;

use super::WorkspaceAccess;

/// `(tool, what it does)`, in the order the tools are declared (`CODING_TOOL_SNIPPETS`).
const TOOLS: [(&str, &str); 7] = [
    ("read_file", "Read files (offset/limit) or list directories"),
    ("list_dir", "List directory entries"),
    ("glob", "Find files by glob"),
    ("grep", "Search file contents"),
    ("edit_file", "Edit files (single or batched edits[], replace_all)"),
    ("write_file", "Create or overwrite files"),
    ("run_command", "Run shell commands"),
];

const SEARCH_RULE: &str = "- Batch independent read, search, and edit calls in parallel; use edit_file edits[] for multi-hunk edits and write_file only for new files or full rewrites.";
const SHELL_SEARCH_RULES: &str = "- Use run_command (ls, rg, find) for search/recursive listing; read_file also lists dirs and supports offset/limit.\n- Batch independent reads/edits in parallel; use edit_file edits[] for multi-hunk edits and write_file only for new files or full rewrites.";
const COMMON_RULES: &str = "- Run ad-hoc checks inline from cwd (`python3 - <<'EOF'`, `node -e ...`), not temp scripts in `/tmp`.\n- Be concise. Skip routine tool-call narration. Final reply: 1-3 short sentences stating what changed and verification result; no file lists or code dumps unless asked.";

/// `codingToolOptionsForAccess`. With Full access commands also search, and there is no approval card
/// for which `run_command` must describe itself. Otherwise the search tools, which need less trust than
/// a command, stay.
pub(super) fn offer_for_access(options: &mut CodingToolsOptions, access: WorkspaceAccess) {
    let full = access == WorkspaceAccess::Full;
    options.include_search_tools = !full;
    options.include_run_command_description = !full;
}

/// `buildCoreCodingSystemPrompt`. `access` is the chat's access to its folder; `None` is a chat that
/// does not code: a Bot's, or one without access.
fn core_prompt(access: Option<WorkspaceAccess>) -> String {
    let Some(access) = access.filter(|access| *access != WorkspaceAccess::None) else {
        return "You are a helpful assistant running inside Aiden. Be concise and accurate.".to_owned();
    };
    let search = access != WorkspaceAccess::Full;
    let tools: Vec<String> = TOOLS
        .iter()
        .filter(|(name, _)| search || !matches!(*name, "list_dir" | "glob" | "grep"))
        .map(|(name, does)| match *name {
            "run_command" if !search => format!("- {name}: {does} (ls, rg, find, tests, git)"),
            _ => format!("- {name}: {does}"),
        })
        .collect();
    let rules = if search { SEARCH_RULE } else { SHELL_SEARCH_RULES };
    format!(
        "You are a coding assistant in Aiden.\n\n<tools>\n{}\n</tools>\n\n<rules>\n{rules}\n{COMMON_RULES}\n</rules>",
        tools.join("\n")
    )
}

/// What the person wrote in the agent folder to tell every chat and task: `SYSTEM.md` in place of Aiden's own
/// start, and `APPEND_SYSTEM.md` behind it (`DefaultResourceLoader`). The same files in a workspace are
/// not trusted, and not read.
#[derive(Default)]
pub(super) struct OwnPrompt {
    start: Option<String>,
    addition: Option<String>,
}

impl OwnPrompt {
    /// # Errors
    /// A file is there but cannot be read as text.
    pub(super) fn read(agent_dir: &Path) -> Result<Self, String> {
        let read = |name: &str| match std::fs::read_to_string(agent_dir.join(name)) {
            Ok(text) => Ok(Some(text.trim_start_matches('\u{feff}').to_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{name} in Aiden's agent folder can't be read: {error}")),
        };
        let start = read("SYSTEM.md")?.filter(|text| !text.trim().is_empty());
        let addition = read("APPEND_SYSTEM.md")?.filter(|text| !text.is_empty());
        Ok(Self { start, addition })
    }

    /// The person's start, or else `ours`, with their addition behind it.
    fn around(self, ours: impl FnOnce() -> String) -> String {
        let mut prompt = self.start.unwrap_or_else(ours);
        if let Some(addition) = self.addition {
            prompt.push_str(&format!("\n\n<addendum>\n{addition}\n</addendum>"));
        }
        prompt
    }
}

/// The start of a scheduled task's instructions, up to the person's `AGENTS.md`. A task's session loads
/// the same two files as a chat, and Pi tells it the model and the folder too
/// (`packages/cli/src/scheduled-inference.ts:180-210`).
pub(super) fn scheduled_prompt(own: OwnPrompt, model: &Model, cwd: Option<&Path>) -> String {
    let start = own.around(|| "You are Aiden executing a scheduled task.".to_owned());
    with_model_and_folder(start, model, cwd)
}

/// The start of a chat's instructions, up to the person's `AGENTS.md`.
pub(super) fn chat_prompt(
    own: OwnPrompt,
    access: Option<WorkspaceAccess>,
    model: &Model,
    cwd: Option<&Path>,
) -> String {
    with_model_and_folder(own.around(|| core_prompt(access)), model, cwd)
}

/// `prompt` with the model and the folder behind it, as Pi appends them (`buildSystemPromptSections`).
fn with_model_and_folder(mut prompt: String, model: &Model, cwd: Option<&Path>) -> String {
    let (id, provider) = (&model.id, &model.provider);
    let name = if model.name.is_empty() { id } else { &model.name };
    let details = if name == id { format!("provider: {provider}") } else { format!("id: {id}, provider: {provider}") };
    prompt.push_str(&format!("\n\n<model>\nYou are powered by the model {name} ({details}).\n</model>"));
    if let Some(cwd) = cwd {
        prompt.push_str(&format!("\n\n<cwd>\n{}\n</cwd>", cwd.to_string_lossy()));
    }
    prompt
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_core::SystemClock;
    use aiden_tools::coding::build_coding_tools;

    use super::*;

    fn model(id: &str, name: &str) -> Model {
        Model {
            id: id.to_owned(),
            name: name.to_owned(),
            provider: "p".to_owned(),
            ..aiden_agent_core::unknown_model()
        }
    }

    /// ts: codingToolOptionsForAccess returns lean 4-tool full mode and search-enabled ask/read-only mode
    #[test]
    fn full_access_offers_four_tools_and_ask_all_seven_as_the_prompt_says() {
        let folder = tempfile::tempdir().unwrap();
        for (access, count) in [(WorkspaceAccess::Full, 4), (WorkspaceAccess::Ask, 7)] {
            let mut options = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
            offer_for_access(&mut options, access);
            let tools = build_coding_tools(folder.path(), options);
            assert_eq!(tools.len(), count);
            let prompt = core_prompt(Some(access));
            let (_, listed) = prompt.split_once("<tools>\n").unwrap();
            let (listed, _) = listed.split_once("\n</tools>").unwrap();
            let listed: Vec<&str> =
                listed.lines().map(|line| line.strip_prefix("- ").unwrap().split_once(": ").unwrap().0).collect();
            assert_eq!(listed, tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>());
            let command = tools.last().unwrap();
            let described = command.parameters.get("properties").and_then(|all| all.get("description"));
            assert_eq!(described.is_some(), access == WorkspaceAccess::Ask);
        }
    }

    /// ts: buildCoreCodingSystemPrompt keeps global static head byte-identical across workspaces and omits <model> unless provided
    #[test]
    fn the_head_is_the_same_in_every_folder_and_names_the_model_once_before_the_folder() {
        let model = model("deepseek-v4.1-flash", "DeepSeek V4.1");
        let full = Some(WorkspaceAccess::Full);
        let prompt = chat_prompt(OwnPrompt::default(), full, &model, Some(Path::new("/tmp/ws-a")));
        let head = core_prompt(full);
        assert!(head.len() > 400 && head.contains("Final reply: 1-3 short sentences") && !head.contains("<model>"));
        assert_eq!(
            prompt,
            format!(
                "{head}\n\n<model>\nYou are powered by the model DeepSeek V4.1 (id: deepseek-v4.1-flash, provider: p).\n</model>\n\n<cwd>\n/tmp/ws-a\n</cwd>"
            )
        );
        assert!(chat_prompt(OwnPrompt::default(), full, &model, Some(Path::new("/tmp/ws-b"))).starts_with(&head));
    }

    #[test]
    fn a_chat_that_does_not_code_hears_of_no_tools() {
        let model = model("m", "m");
        for access in [None, Some(WorkspaceAccess::None)] {
            assert_eq!(
                chat_prompt(OwnPrompt::default(), access, &model, None),
                "You are a helpful assistant running inside Aiden. Be concise and accurate.\n\n<model>\nYou are powered by the model m (provider: p).\n</model>"
            );
        }
    }

    #[test]
    fn the_persons_own_files_take_the_place_of_the_start_and_follow_it() {
        let folder = tempfile::tempdir().unwrap();
        let prompt = || {
            let own = OwnPrompt::read(folder.path())?;
            Ok::<_, String>(chat_prompt(own, Some(WorkspaceAccess::Full), &model("m", "m"), None))
        };
        std::fs::write(folder.path().join("SYSTEM.md"), "\u{feff}Answer in rhymes.").unwrap();
        std::fs::write(folder.path().join("APPEND_SYSTEM.md"), "Never swear.").unwrap();
        assert_eq!(
            prompt().unwrap(),
            "Answer in rhymes.\n\n<addendum>\nNever swear.\n</addendum>\n\n<model>\nYou are powered by the model m (provider: p).\n</model>"
        );
        std::fs::write(folder.path().join("SYSTEM.md"), " \n").unwrap();
        assert!(prompt().unwrap().starts_with("You are a coding assistant in Aiden."));
        std::fs::write(folder.path().join("SYSTEM.md"), [0xff, 0xfe]).unwrap();
        assert!(prompt().unwrap_err().starts_with("SYSTEM.md"));
    }
}
