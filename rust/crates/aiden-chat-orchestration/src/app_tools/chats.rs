//! `aiden_manage_chats` (`chat-manage-tool.ts`): the ordinary chats of this workspace.
//!
//! Nothing here reaches another workspace or a workspace with more access than this chat has.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Object, Value, json, to_value};
use aiden_tools::seam::{ToolResult, ToolSpec};
use serde::Serialize;

use super::{Call, Declaration, Outcome, answer, outside_answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_manage_chats";
/// Its `load_tools` line.
pub const SUMMARY: &str = "List, search, read, rename, pin, mark done, fork, switch, create, or configure chats.";

const MAX_LIST: usize = 50;
/// Messages one read returns at most.
pub const MAX_READ_MESSAGES: usize = 30;
/// Characters of one message a read returns.
pub const MAX_READ_CHARS: usize = 3_000;
/// Characters one read returns in all.
pub const MAX_READ_TOTAL_CHARS: usize = 24_000;
const CANCELLED: &str = "Chat management request was cancelled.";
const SEARCH_CANCELLED: &str = "Chat search was cancelled.";

/// `ChatWorkspacePrivilege`: how much a workspace lets its chats do, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Privilege {
    /// No tools.
    None,
    /// Asks first.
    Ask,
    /// Full access.
    Full,
}

impl Privilege {
    /// A stored `permission`; anything unknown counts as the most access, so it is out of reach.
    pub fn parse(text: &str) -> Self {
        match text {
            "none" => Self::None,
            "ask" => Self::Ask,
            _ => Self::Full,
        }
    }

    /// `isTargetPrivilegeAllowed`.
    pub fn may_reach(self, target: Self) -> bool {
        target <= self
    }
}

/// `ManagedChatSummary`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs, reason = "the chat's own fields")]
pub struct ManagedChat {
    pub id: String,
    pub title: String,
    pub workspace_id: String,
    pub workspace_privilege: Privilege,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// One search over saved chats.
#[derive(Clone, Copy)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct ChatSearch<'a> {
    pub query: &'a str,
    pub workspace_id: &'a str,
    pub privilege: Privilege,
    pub limit: usize,
    pub signal: Option<&'a AbortSignal>,
}

/// What `configure` changes; it applies from the chat's next turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct ChatSetup {
    pub chat_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// What the tool needs from the app. Bot, assistant and helper chats are never offered.
pub trait ChatManagePort: Send + Sync {
    /// The workspace's chats, newest first.
    fn list(&self, workspace_id: &str) -> Result<Vec<ManagedChat>, String>;
    /// One chat.
    fn meta(&self, chat_id: &str) -> Result<Option<ManagedChat>, String>;
    /// The last messages, as `{ id, role, content, createdAt }`.
    fn read(&self, chat_id: &str, limit: usize, per_message: usize, total: usize) -> Result<Vec<Value>, String>;
    /// Matches, as `{ chatId, title, snippet, updatedAt }`.
    fn search(&self, search: &ChatSearch<'_>) -> Result<Vec<Value>, String>;
    /// `{ id, title }`.
    fn rename(&self, chat_id: &str, title: &str) -> Result<Value, String>;
    /// `{ pinned, done }`.
    fn triage(&self, chat_id: &str, pinned: Option<bool>, done: Option<bool>) -> Result<Value, String>;
    /// `{ id, title, workspaceId }`.
    fn fork(&self, chat_id: &str) -> Result<Value, String>;
    /// `{ id, title, workspaceId }`.
    fn create(&self, workspace_id: &str, title: Option<&str>) -> Result<Value, String>;
    /// `{ status: "opened" | "blocked" | "unavailable" }`.
    fn switch(&self, chat_id: &str) -> Result<Value, String>;
    /// `{ providerId?, model?, thinkingLevel? }`.
    fn configure(&self, setup: &ChatSetup) -> Result<Value, String>;
}

const MAX_SEARCHES: usize = 2;

/// Two searches at a time across the app; a finished one hands its permit straight to the next in
/// line, so a new search never overtakes it.
#[derive(Default)]
struct Permits {
    state: Mutex<PermitState>,
    changed: Condvar,
}

#[derive(Default)]
struct PermitState {
    active: usize,
    queue: VecDeque<u64>,
    granted: HashSet<u64>,
    next: u64,
}

static SEARCHES: LazyLock<Arc<Permits>> = LazyLock::new(Arc::default);

struct Permit(Arc<Permits>);

impl Permits {
    fn lock(&self) -> MutexGuard<'_, PermitState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn acquire(permits: &Arc<Self>, signal: Option<&AbortSignal>) -> Result<Permit, String> {
        let aborted = || signal.is_some_and(AbortSignal::aborted);
        if aborted() {
            return Err(SEARCH_CANCELLED.to_owned());
        }
        let ticket = {
            let mut state = permits.lock();
            if state.active < MAX_SEARCHES {
                state.active += 1;
                return Ok(Permit(Arc::clone(permits)));
            }
            state.next += 1;
            let ticket = state.next;
            state.queue.push_back(ticket);
            ticket
        };
        let listener = signal.map(|signal| {
            let permits = Arc::clone(permits);
            signal.add_listener(move || {
                let _state = permits.lock();
                permits.changed.notify_all();
            })
        });
        let mut state = permits.lock();
        let granted = loop {
            if state.granted.remove(&ticket) {
                break true;
            }
            if aborted() {
                state.queue.retain(|waiting| *waiting != ticket);
                break false;
            }
            state = permits.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        };
        drop(state);
        if let (Some(signal), Some(listener)) = (signal, listener) {
            signal.remove_listener(listener);
        }
        if granted { Ok(Permit(Arc::clone(permits))) } else { Err(SEARCH_CANCELLED.to_owned()) }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        match state.queue.pop_front() {
            Some(next) => {
                state.granted.insert(next);
                self.0.changed.notify_all();
            }
            None => state.active -= 1,
        }
    }
}

struct Tool {
    chat_id: String,
    workspace_id: String,
    privilege: Privilege,
    port: Arc<dyn ChatManagePort>,
}

/// `{ chatId, ...rest }`.
fn about(chat_id: &str, rest: Value) -> ToolResult {
    let mut out = Object::new();
    out.insert("chatId", chat_id.into());
    for (key, value) in rest.as_object().cloned().unwrap_or_default() {
        out.insert(key, value);
    }
    answer(&Value::Object(out))
}

impl Tool {
    fn allowed(&self, chat_id: &str) -> Result<ManagedChat, String> {
        let chat = self.port.meta(chat_id)?.ok_or_else(|| format!("Chat \"{chat_id}\" was not found."))?;
        if !self.privilege.may_reach(chat.workspace_privilege) {
            return Err(format!(
                "Chat \"{chat_id}\" belongs to a higher-privilege workspace and cannot be accessed from this chat."
            ));
        }
        if chat.workspace_id != self.workspace_id {
            return Err(format!(
                "Chat \"{chat_id}\" belongs to a different workspace and cannot be accessed from this chat."
            ));
        }
        Ok(chat)
    }

    fn same_workspace(&self, call: &Call<'_>, verb: &str, done: &str) -> Result<(), String> {
        match call.text("workspaceId").filter(|id| !id.is_empty() && *id != self.workspace_id) {
            None => Ok(()),
            Some(_) => Err(format!(
                "Cross-workspace chat {verb} is not permitted. Only chats in the current workspace can be {done}."
            )),
        }
    }

    fn run(&self, call: &Call<'_>) -> Outcome {
        let limit = |default: usize, max: usize| {
            let asked = call.args.get("limit").and_then(Value::as_i64).and_then(|limit| usize::try_from(limit).ok());
            asked.unwrap_or(default).min(max)
        };
        let target = call.text("chatId").unwrap_or(&self.chat_id);
        let title = call.text("title").map(str::trim).filter(|title| !title.is_empty());
        match call.text("action") {
            Some("list") => {
                self.same_workspace(call, "listing", "listed")?;
                let chats: Vec<Value> = self
                    .port
                    .list(&self.workspace_id)?
                    .iter()
                    .filter(|chat| {
                        chat.workspace_id == self.workspace_id && self.privilege.may_reach(chat.workspace_privilege)
                    })
                    .take(limit(20, MAX_LIST))
                    .filter_map(|chat| to_value(chat).ok())
                    .collect();
                Ok(answer(&json!({ "chats": chats })))
            }
            Some("search") => {
                self.same_workspace(call, "search", "searched")?;
                let query = call.text("query").unwrap_or_default().trim();
                if query.is_empty() {
                    return Err("Provide a non-empty search query.".to_owned());
                }
                let _permit = Permits::acquire(&SEARCHES, call.signal)?;
                if call.check().is_err() {
                    return Err(SEARCH_CANCELLED.to_owned());
                }
                let matches = self.port.search(&ChatSearch {
                    query,
                    workspace_id: &self.workspace_id,
                    privilege: self.privilege,
                    limit: limit(15, MAX_LIST),
                    signal: call.signal,
                })?;
                // What another chat holds is outside content for this one.
                Ok(outside_answer(&json!({ "query": query, "matches": matches })))
            }
            Some("read") => {
                let chat = self.allowed(target)?;
                let messages =
                    self.port.read(target, limit(15, MAX_READ_MESSAGES), MAX_READ_CHARS, MAX_READ_TOTAL_CHARS)?;
                let read = json!({
                    "chat": { "id": chat.id, "title": chat.title, "workspaceId": chat.workspace_id },
                    "messages": messages,
                });
                Ok(if target == self.chat_id { answer(&read) } else { outside_answer(&read) })
            }
            Some("rename") => {
                let title = title.ok_or("Provide a non-empty title.")?;
                self.allowed(target)?;
                Ok(answer(&self.port.rename(target, title)?))
            }
            Some(action @ ("pin" | "done")) => {
                self.allowed(target)?;
                let value = Some(call.flag("value").unwrap_or(true));
                let (pinned, done) = if action == "pin" { (value, None) } else { (None, value) };
                Ok(about(target, self.port.triage(target, pinned, done)?))
            }
            Some("fork") => {
                if target == self.chat_id {
                    return Err(
                        "Provide an idle chatId to fork; the currently generating chat cannot be forked mid-response."
                            .to_owned(),
                    );
                }
                self.allowed(target)?;
                Ok(answer(&self.port.fork(target)?))
            }
            Some("switch") => {
                let target = call.need("chatId", "Provide chatId to switch to.")?;
                self.allowed(target)?;
                Ok(about(target, self.port.switch(target)?))
            }
            Some("create") => Ok(answer(&self.port.create(&self.workspace_id, title)?)),
            Some("configure") => self.configure(call, target),
            _ => Err("Unsupported aiden_manage_chats action.".to_owned()),
        }
    }

    fn configure(&self, call: &Call<'_>, target: &str) -> Outcome {
        let field = |name: &str| call.text(name).filter(|text| !text.is_empty()).map(str::to_owned);
        let setup = ChatSetup {
            chat_id: target.to_owned(),
            provider_id: field("providerId"),
            model: field("model"),
            thinking_level: field("thinkingLevel"),
        };
        if setup.provider_id.is_some() != setup.model.is_some() {
            return Err("Provide both providerId and model together when switching models.".to_owned());
        }
        if setup.model.is_none() && setup.thinking_level.is_none() {
            return Err("Provide providerId, model, or thinkingLevel to configure this chat.".to_owned());
        }
        if target != self.chat_id {
            self.allowed(target)?;
        }
        Ok(about(target, self.port.configure(&setup)?))
    }
}

/// `createAidenManageChatsTool`.
pub fn aiden_manage_chats_tool(
    chat_id: &str,
    workspace_id: &str,
    privilege: Privilege,
    port: Arc<dyn ChatManagePort>,
) -> ToolSpec {
    let state = Tool { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned(), privilege, port };
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&[
                "list",
                "search",
                "read",
                "rename",
                "pin",
                "done",
                "fork",
                "switch",
                "create",
                "configure",
            ]),
        )],
        &[
            ("chatId", schema::text(1, 128)),
            ("workspaceId", schema::text(1, 128)),
            ("query", schema::text(1, 200)),
            ("title", schema::text(1, 200)),
            ("value", schema::flag()),
            ("limit", schema::integer(1, MAX_LIST as i64)),
            ("providerId", schema::text(1, 128)),
            ("model", schema::text(1, 200)),
            ("thinkingLevel", schema::one_of(&["off", "minimal", "low", "medium", "high", "xhigh"])),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Manage chats",
            description: "List, search, read, rename, pin, mark done, fork (idle chats), switch to, create, or configure (model/thinking level for subsequent turns) regular non-Bot chats within your workspace privilege ceiling. Never changes workspace permissions.".to_owned(),
            parameters,
            cancelled: CANCELLED,
        },
        move |call| state.run(call),
    )
}
