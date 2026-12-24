//! `terminal_panel` (`terminal-panel-tool.ts`): the workspace Terminal panel's sessions. Whatever a
//! terminal printed is outside text, and typing into one runs commands, so everything but the list
//! asks as a shell command does.

use std::sync::Arc;

use aiden_json::{Object, Value, json};
use aiden_tools::seam::ToolSpec;

use super::{Declaration, Record, answer, outside_answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "terminal_panel";
/// Its `load_tools` line.
pub const SUMMARY: &str = "List, open, read, send input to, or close Aiden's integrated workspace Terminal panel.";

const MIN_READ_CHARS: usize = 256;
const DEFAULT_READ_CHARS: usize = 8_000;
/// The most output one read answers with.
pub const MAX_READ_CHARS: usize = 32_000;
const MAX_SEND_CHARS: usize = 16_000;

/// One open terminal of the chat's workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSession {
    /// Its id.
    pub id: String,
    /// The workspace it belongs to.
    pub workspace_id: String,
    /// The folder it opened in.
    pub cwd: String,
    /// Its shell.
    pub resolved_shell: String,
    /// The program running in front of the shell.
    pub foreground_command: Option<String>,
}

impl TerminalSession {
    /// What the approval card says a call does to this terminal; `None` for a call that needs none.
    pub fn approval_summary(&self, args: &Object) -> Option<String> {
        let foreground = self.foreground_command.as_ref().map(|name| format!(", foreground: {name}"));
        let terminal =
            format!("workspace terminal ({}, cwd: {}{})", self.id, self.cwd, foreground.as_deref().unwrap_or_default());
        match args.get("action").and_then(Value::as_str)? {
            "send" => {
                let input = args.get("input").and_then(Value::as_str).unwrap_or_default();
                Some(format!("Send input to {terminal}: {}", aiden_json::to_string(&input.into())))
            }
            "read" => Some(format!("Read output from {terminal}")),
            "close" => Some(format!("Close {terminal} and stop what runs in it")),
            _ => None,
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "workspaceId": self.workspace_id,
            "cwd": self.cwd,
            "resolvedShell": self.resolved_shell,
            "foregroundCommand": self.foreground_command.as_deref().map_or(Value::Null, Value::from),
        })
    }
}

/// The newest output of a terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalOutput {
    /// Its last characters, at most what was asked for.
    pub text: String,
    /// Grows with the output.
    pub sequence: u64,
    /// Earlier output was left out.
    pub truncated: bool,
}

/// The panel, for one chat's workspace.
pub trait TerminalPanelPort: Send + Sync {
    /// Its open sessions, oldest first.
    fn list(&self) -> Result<Vec<TerminalSession>, String>;
    /// Starts one more shell in the workspace folder.
    fn open(&self) -> Result<TerminalSession, String>;
    /// The last `max_chars` characters a session printed.
    fn read(&self, session_id: &str, max_chars: usize) -> Result<TerminalOutput, String>;
    /// Types into a session.
    fn send(&self, session_id: &str, input: &str) -> Result<(), String>;
    /// Ends a session and what runs in it.
    fn close(&self, session_id: &str) -> Result<(), String>;
}

/// `createTerminalPanelTool`.
pub fn terminal_panel_tool(port: Arc<dyn TerminalPanelPort>) -> ToolSpec {
    let bound = |chars: usize| i64::try_from(chars).unwrap_or(i64::MAX);
    let declaration = Declaration {
        name: TOOL_NAME,
        label: "Terminal panel",
        description: "Inspect or control Aiden's integrated workspace Terminal panel: list open sessions, open a terminal, read recent output, send input, or close a session.".to_owned(),
        parameters: schema::exact(
            &[("action", schema::one_of(&["list", "open", "read", "send", "close"]))],
            &[
                ("sessionId", schema::text(1, 128)),
                ("input", schema::text(1, MAX_SEND_CHARS)),
                ("maxChars", schema::integer(bound(MIN_READ_CHARS), bound(MAX_READ_CHARS))),
            ],
        ),
        cancelled: "Terminal panel request was cancelled.",
    };
    tool(declaration, move |call| {
        let session = call.text("sessionId").map(str::trim).filter(|id| !id.is_empty());
        match call.text("action") {
            Some("list") => {
                let sessions: Vec<Value> = port.list()?.iter().map(TerminalSession::to_value).collect();
                Ok(answer(&json!({ "sessions": sessions })))
            }
            Some("open") => Ok(answer(&json!({ "opened": true, "session": port.open()?.to_value() }))),
            Some("read") => {
                let session = match session {
                    Some(id) => id.to_owned(),
                    None => port.list()?.into_iter().next().ok_or("No open terminal session in this workspace.")?.id,
                };
                let limit = call.count("maxChars", MIN_READ_CHARS..=MAX_READ_CHARS, DEFAULT_READ_CHARS);
                let output = port.read(&session, limit)?;
                let read = Record::default()
                    .with("sessionId", session)
                    .with("sequence", output.sequence as f64)
                    .with("truncated", output.truncated)
                    .with("output", output.text);
                Ok(outside_answer(&read.build()))
            }
            Some("send") => {
                let session = session
                    .ok_or("Provide an explicit sessionId (call list first) before sending input to a terminal.")?;
                let input = call.need("input", "Provide non-empty input to send to the terminal.")?;
                port.send(session, input)?;
                Ok(answer(&json!({ "sent": true, "sessionId": session, "bytes": input.len() })))
            }
            Some("close") => {
                let session = session.ok_or("Provide the sessionId of the terminal to close.")?;
                port.close(session)?;
                Ok(answer(&json!({ "closed": true, "sessionId": session })))
            }
            _ => Err("Unsupported terminal_panel action.".to_owned()),
        }
    })
}
