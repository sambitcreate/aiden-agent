//! What an approval card says about a call of the tools that operate Aiden
//! itself (their cases in `summarizeToolCall`).

use aiden_core::utf16_prefix;
use aiden_json::{Object, Value};

use super::js_string_of;

/// The line for one call, or `None` for any other tool.
pub(super) fn summarize(tool_name: &str, args: &Value) -> Option<String> {
    let none = Object::new();
    let call = Call(args.as_object().unwrap_or(&none));
    Some(match tool_name {
        "aiden_manage_mcp" => call.mcp(),
        "aiden_manage_chats" => call.chats(),
        "aiden_git" => call.git(),
        "pull_request" => call.pull_request(),
        "aiden_bots" => call.bots(),
        "terminal_panel" => call.terminal(),
        "create_images_studio" => {
            format!("Run Create Images Studio workflow {} (may incur provider charges)", call.shown("workflowId"))
        }
        "aiden_voice" => call.voice(),
        _ => return None,
    })
}

struct Call<'a>(&'a Object);

fn quoted(text: &str) -> String {
    aiden_json::to_string(&Value::from(text))
}

fn joined(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

impl Call<'_> {
    /// `String(value ?? "?")`.
    fn shown(&self, key: &str) -> String {
        js_string_of(self.0.get(key))
    }

    /// `String(value ?? "")`, as a JSON string.
    fn complete(&self, key: &str) -> String {
        quoted(&self.written(key))
    }

    fn written(&self, key: &str) -> String {
        match self.0.get(key) {
            None | Some(Value::Null) => String::new(),
            value => js_string_of(value),
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str()
    }

    fn named(&self, key: &str) -> Option<String> {
        self.text(key).filter(|text| !text.is_empty()).map(|text| format!("{key} {text}"))
    }

    fn is(&self, key: &str) -> bool {
        self.0.get(key).and_then(Value::as_bool) == Some(true)
    }

    fn mcp(&self) -> String {
        match self.text("action") {
            Some("test") => {
                format!("Test/reconnect MCP server {} (uses stored server credentials)", self.shown("serverId"))
            }
            _ => format!("Manage MCP ({})", self.shown("action")),
        }
    }

    fn terminal(&self) -> String {
        match self.text("action") {
            Some("open") => "Open a new interactive shell session in the workspace terminal panel".to_owned(),
            Some("read") => {
                let session = self.text("sessionId").map(|id| format!(" ({id})")).unwrap_or_default();
                format!("Read output from workspace terminal{session}")
            }
            Some("close") => {
                format!("Close workspace terminal ({}) and stop what runs in it", self.shown("sessionId"))
            }
            _ => {
                format!("Send input to workspace terminal ({}): {}", self.shown("sessionId"), self.complete("input"))
            }
        }
    }

    fn voice(&self) -> String {
        match self.shown("action").as_str() {
            "search_dictation_history" => {
                let query = self.text("query").map(str::trim).filter(|query| !query.is_empty());
                let query = query.map(|query| format!(" for {}", quoted(query))).unwrap_or_default();
                let limit = if self.0.contains_key("limit") { self.shown("limit") } else { "10".to_owned() };
                format!("Search global dictation history{query} (limit {limit})")
            }
            action => format!("Voice control ({action})"),
        }
    }

    fn chats(&self) -> String {
        let chat = self.text("chatId").unwrap_or("current");
        match self.shown("action").as_str() {
            "configure" => {
                let model = self.text("providerId").zip(self.text("model"));
                let parts = joined([
                    model.map(|(provider, model)| format!("model {provider}/{model}")),
                    self.text("thinkingLevel").map(|level| format!("thinking {level}")),
                ]);
                format!("Configure chat {chat} ({})", if parts.is_empty() { "settings" } else { &parts })
            }
            "rename" => format!("Rename chat {chat} to {}", self.complete("title")),
            "fork" => format!("Fork chat {}", self.shown("chatId")),
            "create" => {
                let title = self.text("title").map(|title| format!(": {}", quoted(title))).unwrap_or_default();
                format!("Create new chat in current workspace{title}")
            }
            action => format!("Manage chats ({action})"),
        }
    }

    fn git(&self) -> String {
        match self.shown("action").as_str() {
            "push" => {
                let head = self.text("expectedHead").filter(|head| !head.is_empty());
                let upstream = if self.is("setUpstream") { "set upstream" } else { "existing upstream only" };
                let details = joined([
                    self.named("branch"),
                    self.named("remote"),
                    head.map(|head| format!("head {}", utf16_prefix(head, 12))),
                    Some(upstream.to_owned()),
                ]);
                format!("Push git branch to remote ({details})")
            }
            "commit" => {
                let staged = if self.is("stageAll") { "staging all changes" } else { "staged changes only" };
                let details = joined([Some(staged.to_owned()), self.named("branch")]);
                format!(
                    "Commit git changes ({details}; runs repository hooks). Complete message (JSON-quoted): {}",
                    self.complete("message")
                )
            }
            action @ ("create_branch" | "checkout") => {
                let action = action.replace('_', " ");
                format!("Git {action} (may run repository hooks): {}", self.shown("branch"))
            }
            action => format!("Git {action}"),
        }
    }

    fn pull_request(&self) -> String {
        let human = if self.is("isHumanThread") { "human " } else { "" };
        match self.shown("action").as_str() {
            action @ ("merge" | "enable_auto_merge") => format!(
                "{} PR #{} ({}, head {})",
                if action == "merge" { "Merge" } else { "Enable auto-merge" },
                self.shown("pullNumber"),
                self.text("method").unwrap_or("squash"),
                self.shown("expectedHeadSha"),
            ),
            "create" => {
                let flags = joined([
                    self.text("base").map(|base| format!("base {base}")),
                    self.is("draft").then(|| "draft".to_owned()),
                ]);
                let flags = if flags.is_empty() { flags } else { format!(" ({flags})") };
                let title = self.shown("title");
                // Everything that is posted is shown. Main leaves the description out.
                if self.written("body").is_empty() {
                    return format!("Create pull request{flags}: {title}");
                }
                format!(
                    "Create pull request{flags}: {title}. Complete description (JSON-quoted): {}",
                    self.complete("body")
                )
            }
            "rerun_failed" => format!("Rerun failed CI jobs for run {}", self.shown("runId")),
            // Main cuts the reply at 500 characters without saying so.
            "reply_thread" => format!(
                "Reply to {human}PR review thread {}. Complete text (JSON-quoted): {}",
                self.shown("threadId"),
                self.complete("body")
            ),
            "resolve_thread" => format!("Resolve {human}PR review thread {}", self.shown("threadId")),
            action => format!("Pull request {action}"),
        }
    }

    fn bots(&self) -> String {
        match self.shown("action").as_str() {
            "message" => format!(
                "Send message to Bot {}. Complete text (JSON-quoted): {}",
                self.shown("botId"),
                self.complete("text")
            ),
            "resume" => format!("Unpause / resume Bot {}", self.shown("botId")),
            action => format!("Bot {action}"),
        }
    }
}
