//! What the model is told about each workspace tool, word for word as in
//! `main/services/coding-tools.ts`.

use aiden_json::{Value, json};
use aiden_shared::edit_hunks::with_declared_edits;

use super::unsearched::GREP_PATH_DESCRIPTION;
use super::{MAX_SEARCH_PATTERN_CHARS, RUN_COMMAND_DESCRIPTION_GUIDANCE};
use crate::seam::{Execute, ReplayPolicy, ToolSpec};

fn spec(name: &str, label: &str, description: &str, parameters: Value, replay: ReplayPolicy, run: Execute) -> ToolSpec {
    let mut tool = ToolSpec::new(name, run);
    tool.label = label.to_owned();
    tool.description = description.to_owned();
    tool.parameters = parameters;
    tool.replay = Some(replay);
    tool
}

pub(super) fn read_file(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "required": ["path"], "properties": {
        "path": {"type": "string"},
        "offset": {"type": "integer", "minimum": 1, "description": "1-based start line."},
        "limit": {"type": "integer", "minimum": 1, "description": "Max lines to read."},
    }});
    let description = "Read a file (optional offset/limit) or list a directory.";
    spec("read_file", "Read File", description, parameters, ReplayPolicy::Safe, run)
}

pub(super) fn list_dir(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "properties": {
        "path": {"type": "string", "description": "Directory relative to the workspace folder (default root)."},
    }});
    let description = "List the entries of a directory in the workspace folder.";
    spec("list_dir", "List Directory", description, parameters, ReplayPolicy::Safe, run)
}

pub(super) fn glob(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "required": ["pattern"], "properties": {
        "pattern": {"type": "string", "maxLength": MAX_SEARCH_PATTERN_CHARS, "description": "Glob pattern relative to the workspace folder."},
    }});
    let description = "Find files in the workspace folder matching a glob pattern, e.g. \"src/**/*.ts\". Large searches return an incomplete-result notice.";
    spec("glob", "Find Files", description, parameters, ReplayPolicy::Safe, run)
}

pub(super) fn grep(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "required": ["pattern"], "properties": {
        "pattern": {"type": "string", "maxLength": MAX_SEARCH_PATTERN_CHARS, "description": "Regular expression to search for (supports leading (?i)/(?m)/(?s))."},
        "path": {"type": "string", "description": GREP_PATH_DESCRIPTION},
        "ignore_case": {"type": "boolean", "description": "Case-insensitive search."},
        "glob": {"type": "string", "maxLength": MAX_SEARCH_PATTERN_CHARS, "description": "Filter files by glob, e.g. \"*.ts\"."},
        "context": {"type": "integer", "minimum": 0, "maximum": 10, "description": "Context lines before and after each match."},
    }});
    let description = "Search the workspace folder for lines matching a JavaScript regular expression. Returns file:line: match, capped at 200 hits. Skips hidden, dependency and build folders unless path names one. A search that stops early says what it did not reach.";
    spec("grep", "Search Files", description, parameters, ReplayPolicy::Safe, run)
}

pub(super) fn edit_file(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "required": ["path"], "properties": {
        "path": {"type": "string"},
        "old_string": {"type": "string"},
        "new_string": {"type": "string"},
        "replace_all": {"type": "boolean"},
        "edits": {
            "type": "array",
            "items": {"type": "object", "required": ["old_string", "new_string"], "properties": {
                "old_string": {"type": "string"},
                "new_string": {"type": "string"},
                "replace_all": {"type": "boolean"},
            }},
            "description": "Batch multiple edits.",
        },
    }});
    let description = "Edit an existing file. Use old_string/new_string or batch edits[].";
    let mut tool = spec("edit_file", "Edit File", description, parameters, ReplayPolicy::Never, run);
    tool.prepare_arguments = Some(with_declared_edits);
    tool
}

pub(super) fn write_file(run: Execute) -> ToolSpec {
    let parameters = json!({"type": "object", "required": ["path", "content"], "properties": {
        "path": {"type": "string"},
        "content": {"type": "string"},
    }});
    let description = "Create or overwrite a file (creates parent dirs).";
    spec("write_file", "Write File", description, parameters, ReplayPolicy::Never, run)
}

pub(super) fn run_command(run: Execute, described: bool) -> ToolSpec {
    let parameters = if described {
        json!({"type": "object", "required": ["command", "description"], "properties": {
            "command": {"type": "string"},
            "description": {"type": "string", "pattern": "\\S", "description": RUN_COMMAND_DESCRIPTION_GUIDANCE},
        }})
    } else {
        json!({"type": "object", "required": ["command"], "properties": {"command": {"type": "string"}}})
    };
    let description = "Run a shell command in the workspace folder.";
    spec("run_command", "Run Command", description, parameters, ReplayPolicy::Never, run)
}
