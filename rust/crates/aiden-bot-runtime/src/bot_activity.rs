//! Bot activity phases, tool phase/app classification, and step wording
//! (`renderer/shared/bot-activity.ts`).

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// Longest connection label shown in a status line (`BOT_APP_LABEL_CHARS`).
pub const BOT_APP_LABEL_CHARS: usize = 40;

/// Elapsed time threshold before showing elapsed duration (20s).
pub const BOT_ELAPSED_AFTER_MS: u64 = 20_000;

/// Threshold for "still going" copy (2 minutes).
pub const BOT_STILL_GOING_AFTER_MS: u64 = 120_000;

/// Threshold for "taking longer than usual" copy (10 minutes).
pub const BOT_TAKING_LONGER_AFTER_MS: u64 = 10 * 60_000;

/// Screen-reader announcement gap (2s).
pub const BOT_ANNOUNCE_GAP_MS: u64 = 2_000;

/// All Bot activity phases (`BOT_ACTIVITY_PHASES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotActivityPhase {
    Preparing,
    Thinking,
    Reading,
    Photo,
    Searching,
    Command,
    Editing,
    App,
    Helper,
    Computer,
    Remembering,
    Routine,
    Working,
    Writing,
    Waiting,
    Tidying,
    Stopping,
    Resuming,
    Reconnecting,
}

/// The phases an active tool maps to (`BotToolPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotToolPhase {
    Reading,
    Photo,
    Searching,
    Command,
    Editing,
    App,
    Helper,
    Computer,
    Remembering,
    Routine,
    Working,
    Waiting,
}

impl BotToolPhase {
    /// Convert to the corresponding [`BotActivityPhase`].
    pub fn as_activity_phase(self) -> BotActivityPhase {
        match self {
            Self::Reading => BotActivityPhase::Reading,
            Self::Photo => BotActivityPhase::Photo,
            Self::Searching => BotActivityPhase::Searching,
            Self::Command => BotActivityPhase::Command,
            Self::Editing => BotActivityPhase::Editing,
            Self::App => BotActivityPhase::App,
            Self::Helper => BotActivityPhase::Helper,
            Self::Computer => BotActivityPhase::Computer,
            Self::Remembering => BotActivityPhase::Remembering,
            Self::Routine => BotActivityPhase::Routine,
            Self::Working => BotActivityPhase::Working,
            Self::Waiting => BotActivityPhase::Waiting,
        }
    }
}

fn browser_tool_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^browser_[a-z]+(?:_[a-z]+)*$").ok()).as_ref()
}

fn mcp_agent_tool_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([a-z0-9]+(?:_[a-z0-9]+)*)__[A-Za-z0-9_]+$").ok()).as_ref()
}

fn mcp_prefix_collision_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"_[0-9a-f]{6}$").ok()).as_ref()
}

fn is_browser_tool(tool_name: &str) -> bool {
    browser_tool_regex().is_some_and(|re| re.is_match(tool_name))
}

/// The app label of a tool: the Bot's own computer or browser, or an MCP/Composio tool's
/// connection; otherwise `None`.
pub fn bot_tool_app(tool_name: &str) -> Option<String> {
    let key = if is_browser_tool(tool_name) { "browser" } else { tool_name };
    match key {
        "computer" => return Some("its computer".to_owned()),
        "browser" => return Some("its browser".to_owned()),
        _ => {}
    }
    let caps = mcp_agent_tool_regex()?.captures(tool_name)?;
    let prefix = caps.get(1)?.as_str();
    let stripped_collision = match mcp_prefix_collision_regex() {
        Some(re) => re.replace(prefix, ""),
        None => std::borrow::Cow::Borrowed(prefix),
    };
    let base = if stripped_collision.is_empty() { prefix } else { stripped_collision.as_ref() };
    let without_digit_lead = if let Some(rest) = base.strip_prefix("mcp_")
        && rest.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
    {
        rest
    } else {
        base
    };
    let label: String = without_digit_lead
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(chars.as_str());
                    s
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        return None;
    }
    let chars: Vec<char> = label.chars().collect();
    if chars.len() > BOT_APP_LABEL_CHARS {
        Some(chars[..BOT_APP_LABEL_CHARS].iter().collect::<String>().trim_end().to_owned())
    } else {
        Some(label)
    }
}

/// The phase an active tool puts its Bot in.
pub fn bot_tool_phase(tool_name: &str, app: Option<&str>) -> BotToolPhase {
    let key = if is_browser_tool(tool_name) { "browser" } else { tool_name };
    match key {
        "read_file" | "list_dir" | "glob" | "grep" => BotToolPhase::Reading,
        "edit_file" | "write_file" => BotToolPhase::Editing,
        "run_command" | "computer_shell" => BotToolPhase::Command,
        "web_search" => BotToolPhase::Searching,
        "computer_use" | "form_fill" => BotToolPhase::Computer,
        "computer" | "browser" => BotToolPhase::App,
        "inspect_image" => BotToolPhase::Photo,
        "subagent" | "message_bot" => BotToolPhase::Helper,
        "bot_memory" => BotToolPhase::Remembering,
        "routines" | "routine_notes" => BotToolPhase::Routine,
        "ask_user_question" | "hand_off" | "request_access" | "sign_in" => BotToolPhase::Waiting,
        _ => {
            if app.is_some() {
                BotToolPhase::App
            } else {
                BotToolPhase::Working
            }
        }
    }
}

/// A finished step, past tense: `"Read 1 file"`, `"Read 6 files"`, `"Used Notion"`.
pub fn bot_step_phrase(kind: BotToolPhase, count: usize, app: Option<&str>) -> String {
    let name = app.unwrap_or("an app");
    let one = count <= 1;
    match kind {
        BotToolPhase::Reading => {
            if one {
                "Read 1 file".to_owned()
            } else {
                format!("Read {count} files")
            }
        }
        BotToolPhase::Editing => {
            if one {
                "Edited 1 file".to_owned()
            } else {
                format!("Edited {count} files")
            }
        }
        BotToolPhase::Command => {
            if one {
                "Ran a command".to_owned()
            } else {
                format!("Ran {count} commands")
            }
        }
        BotToolPhase::Searching => {
            if one {
                "Searched the web".to_owned()
            } else {
                format!("Searched the web {count} times")
            }
        }
        BotToolPhase::Photo => {
            if one {
                "Looked at your photo".to_owned()
            } else {
                format!("Looked at {count} photos")
            }
        }
        BotToolPhase::Computer => {
            if one {
                "Used your Mac".to_owned()
            } else {
                format!("Used your Mac {count} times")
            }
        }
        BotToolPhase::Helper => {
            if one {
                "Asked a helper".to_owned()
            } else {
                format!("Asked {count} helpers")
            }
        }
        BotToolPhase::Remembering => "Updated its memory".to_owned(),
        BotToolPhase::Routine => {
            if one {
                "Set up a routine".to_owned()
            } else {
                format!("Worked on {count} routines")
            }
        }
        BotToolPhase::App => {
            if one {
                format!("Used {name}")
            } else {
                format!("Used {name} {count} times")
            }
        }
        BotToolPhase::Waiting => {
            if one {
                "Asked you a question".to_owned()
            } else {
                format!("Asked you {count} questions")
            }
        }
        BotToolPhase::Working => {
            if one {
                "Used a tool".to_owned()
            } else {
                format!("Used {count} tools")
            }
        }
    }
}

/// One finished call, past tense: its tool's own phrase, else its phase's phrase.
pub fn bot_tool_step_label(tool_name: &str, kind: BotToolPhase, app: Option<&str>) -> String {
    if tool_name == "message_bot" {
        return match app {
            Some(name) => format!("Messaged {name}"),
            None => "Messaged a Bot".to_owned(),
        };
    }
    match tool_name {
        "codemode" => "Ran a script".to_owned(),
        "hand_off" => "Handed you a step".to_owned(),
        "request_access" => "Asked you for access".to_owned(),
        "sign_in" => "Asked you to sign in".to_owned(),
        _ => bot_step_phrase(kind, 1, app),
    }
}

/// The bare verb phrase for `"Couldn’t …"` and `"Blocked: …"`.
pub fn bot_step_infinitive(kind: BotToolPhase, app: Option<&str>) -> String {
    let name = app.unwrap_or("an app");
    match kind {
        BotToolPhase::Reading => "read a file".to_owned(),
        BotToolPhase::Editing => "edit a file".to_owned(),
        BotToolPhase::Command => "run a command".to_owned(),
        BotToolPhase::Searching => "search the web".to_owned(),
        BotToolPhase::Photo => "look at your photo".to_owned(),
        BotToolPhase::Computer => "use your Mac".to_owned(),
        BotToolPhase::Helper => "ask a helper".to_owned(),
        BotToolPhase::Remembering => "update its memory".to_owned(),
        BotToolPhase::Routine => "set up a routine".to_owned(),
        BotToolPhase::App => format!("use {name}"),
        BotToolPhase::Waiting => "ask you a question".to_owned(),
        BotToolPhase::Working => "use a tool".to_owned(),
    }
}
