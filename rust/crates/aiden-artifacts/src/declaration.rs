//! What a model is told about the parameters of `workspace_artifact`.

use aiden_json::schema::literals;
use aiden_json::{Value, json};

use crate::markup_edits::MAX_MARKUP_EDITS;
use crate::types::WORKSPACE_ARTIFACT_LIMITS;
/// The rules of an action's command template, as `tool.ts` tells them to the model.
const ACTION_COMMAND_DESCRIPTION: &str = "Command template; each {{param}}, an unquoted word alone or joined only to plain text (HEAD:{{file}}), becomes the value as one literal argument. With a {{param}} it runs without a shell (only quotes, | && || ; and 2>&1, >/dev/null, 2>/dev/null), and every command must start with an allowed program (git, gh pr/issue/run/repo/release/label/workflow verbs, or text tools such as grep, jq, sort). A {{param}} may sit only in a slot that program's table lists (an option value such as -m, -e, --title, --body, --search or --limit, or a text, file, branch, revision or number operand); other positions are refused with the allowed forms named, and an option the table does not list is refused with the options it does list (remove it; the rest still works). git diff, log and show -U/--unified, git log --pretty/--format, git pull -j and grep --context take a value only joined, so page data cannot fill them: write a fixed -U5 or --pretty=oneline, or grep -C {{n}}. git branch --list/-l and git tag -l take a text pattern; git stash show/apply/pop/drop also take stash@{n}. gh repo view/list take no {{param}} operand and --search refuses repo:, org:, user: and owner:. git runs with GIT_LITERAL_PATHSPECS=1 (a file value's * ? [ are part of its name; no :), a checkout, tag, cherry-pick or revert revision gets -- after it (and its options) when the template has none, a log, show or reset operand gets one only when its value is not also a file in the workspace (write {{rev}} -- for a revision and -- {{file}} for a file: without them a branch named like a folder is ambiguous and a deleted file is an unknown revision; in git log or show write options, with their values, before that value, since git reads none after a file), and git show HEAD:{{file}} runs as HEAD:./file (:0:{{file}} as :0:./file; write the stage literally), read from the workspace.";

pub(crate) fn workspace_artifact_parameters() -> Value {
    let limits = WORKSPACE_ARTIFACT_LIMITS;
    let source = json!({
        "type": "object",
        "required": ["name", "kind"],
        "properties": {
            "name": { "type": "string", "description": "Identifier the page reads as $name." },
            "kind": literals(&["shell", "file"]),
            "command": { "type": "string", "description": "kind shell: a read-only command run in the workspace folder." },
            "file": { "type": "string", "description": "kind file: a workspace-relative path." },
            "parse": literals(&["json", "lines", "text"])
        }
    });
    let action = json!({
        "type": "object",
        "required": ["name", "label", "command"],
        "properties": {
            "name": { "type": "string", "description": "Identifier buttons call as run(\"name\", …)." },
            "label": { "type": "string", "description": "What the button does, shown when the person confirms it." },
            "command": { "type": "string", "description": ACTION_COMMAND_DESCRIPTION },
            "params": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["name"],
                    "properties": { "name": { "type": "string" }, "type": literals(&["string", "number"]) }
                }
            }
        }
    });
    json!({
        "type": "object",
        "required": ["operation"],
        "properties": {
            "operation": literals(&["create", "update", "list", "get", "check", "delete", "run", "restore"]),
            "id": { "type": "string", "description": "The artifact id from list; required for update, get, delete, run and restore." },
            "offset": { "type": "integer", "minimum": 0, "description": "get: the first character of the markup to show (default 0)." },
            "length": { "type": "integer", "minimum": 1, "description": "get: how many characters of the markup to show (default all)." },
            "revision": { "type": "integer", "minimum": 1, "description": "restore: one of the page's earlierRevisions from list." },
            "baseVersion": {
                "type": "integer",
                "minimum": 1,
                "description": "update: the revision you read the page at (from get or list). If the page has changed since, in another chat or by the person, nothing is saved and the error says what changed and the current revision."
            },
            "action": { "type": "string", "description": "run: the name of the page's action, from list." },
            "args": {
                "type": "array",
                "items": { "anyOf": [{ "type": "string" }, { "type": "number" }] },
                "maxItems": limits.params,
                "description": "run: one value per param of the action, in order."
            },
            "title": { "type": "string", "maxLength": limits.title_chars, "description": "Short visible name; required for create." },
            "description": {
                "type": "string",
                "maxLength": limits.description_chars,
                "description": "One line on what the page is for."
            },
            "markup": {
                "type": "string",
                "description": "Aiden UI Markup for the page (the catalog visualize_guide lists), starting with <Visual title=\"…\">. Source data binds as $name; a source that has not loaded yet is null. Buttons may call run(\"actionName\", value…) and compose(\"text\") as well as sendPrompt, openUrl, copy and setState. Required for create; omit on update to keep the page, or send edits instead to change part of it."
            },
            "edits": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_MARKUP_EDITS,
                "items": {
                    "type": "object",
                    "required": ["old", "new"],
                    "properties": {
                        "old": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Exact text from the saved markup (from get), matching one place only."
                        },
                        "new": { "type": "string", "description": "The text to put in its place; \"\" removes it." }
                    }
                },
                "description": "update or check, instead of markup: replacements applied in order to the page's saved markup. All or nothing: if any old text is missing or matches more than one place, nothing is saved and the error names that edit. Line breaks in old match the page's (LF, CRLF or CR), and new takes the page's own. The edited page is checked like a full save."
            },
            "layout": literals(&["column", "wide"]),
            "sources": { "type": "array", "items": source, "maxItems": limits.sources },
            "actions": { "type": "array", "items": action, "maxItems": limits.actions },
            "refresh": {
                "type": "object",
                "properties": {
                    "onOpen": { "type": "boolean", "description": "Re-read sources when the page is shown (default true)." },
                    "intervalSeconds": {
                        "type": "number",
                        "description": format!(
                            "Also re-read this often while the page is visible; at least {}.",
                            limits.min_interval_seconds
                        )
                    }
                }
            }
        }
    })
}
