//! Which calls of the tools that operate Aiden itself wait for the person
//! (the `…RequiresApproval` classifiers in `git-manage-tool.ts`,
//! `github/pull-request-tool.ts`, `chat-manage-tool.ts`, `mcp-manage-tool.ts`,
//! `bot-bridge-tool.ts`, `terminal-panel-tool.ts`, `voice-control-tool.ts` and
//! `aiden-utility-tools.ts`).

use aiden_json::Value;

/// `aiden_git`.
pub const AIDEN_GIT_TOOL_NAME: &str = "aiden_git";
/// `pull_request`.
pub const PULL_REQUEST_TOOL_NAME: &str = "pull_request";
/// `aiden_manage_chats`.
pub const AIDEN_MANAGE_CHATS_TOOL_NAME: &str = "aiden_manage_chats";
/// `aiden_manage_mcp`.
pub const AIDEN_MANAGE_MCP_TOOL_NAME: &str = "aiden_manage_mcp";
/// `aiden_bots`.
pub const AIDEN_BOTS_TOOL_NAME: &str = "aiden_bots";
/// `terminal_panel`.
pub const TERMINAL_PANEL_TOOL_NAME: &str = "terminal_panel";
/// `aiden_voice`.
pub const AIDEN_VOICE_TOOL_NAME: &str = "aiden_voice";
/// `create_images_studio`.
pub const CREATE_IMAGES_STUDIO_TOOL_NAME: &str = "create_images_studio";

/// How a call that changes something is approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppToolApproval {
    /// Under the chat's approval mode.
    Mutate,
    /// Only by the person, in every mode.
    Explicit,
}

/// What a call of one of these tools needs; `None` runs without asking (and for every other tool).
pub fn app_tool_approval(tool_name: &str, args: &Value) -> Option<AppToolApproval> {
    use AppToolApproval::{Explicit, Mutate};
    let args = args.as_object()?;
    let action = args.get("action")?.as_str()?;
    match (tool_name, action) {
        (AIDEN_GIT_TOOL_NAME, "push") => Some(Explicit),
        (AIDEN_GIT_TOOL_NAME, "commit" | "create_branch" | "checkout") => Some(Mutate),
        (PULL_REQUEST_TOOL_NAME, "merge" | "enable_auto_merge") => Some(Explicit),
        (PULL_REQUEST_TOOL_NAME, "reply_thread" | "resolve_thread") => {
            let human = args.get("isHumanThread").and_then(Value::as_bool) == Some(true);
            Some(if human { Explicit } else { Mutate })
        }
        (PULL_REQUEST_TOOL_NAME, "create" | "rerun_failed") => Some(Mutate),
        // Another model can cost more and sees the whole chat.
        (AIDEN_MANAGE_CHATS_TOOL_NAME, "configure")
            if args.contains_key("providerId") || args.contains_key("model") =>
        {
            Some(Explicit)
        }
        (AIDEN_MANAGE_CHATS_TOOL_NAME, "rename" | "pin" | "done" | "fork" | "create" | "configure") => Some(Mutate),
        // A test signs in with the server's saved credentials.
        (AIDEN_MANAGE_MCP_TOOL_NAME, "test") => Some(Explicit),
        (AIDEN_BOTS_TOOL_NAME, "message" | "resume") => Some(Explicit),
        // A terminal's output can hold secrets, and typing into one runs commands.
        (TERMINAL_PANEL_TOOL_NAME, "open" | "read" | "send" | "close") => Some(Mutate),
        (AIDEN_VOICE_TOOL_NAME, "search_dictation_history") => Some(Mutate),
        // Image requests are paid.
        (CREATE_IMAGES_STUDIO_TOOL_NAME, "run_workflow") => Some(Explicit),
        _ => None,
    }
}
