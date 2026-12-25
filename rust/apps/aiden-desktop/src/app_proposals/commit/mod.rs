//! What approving a card does (`app-proposals/service-main.ts`).
//!
//! Each change runs on the window's thread through the same code Settings uses, and checks again
//! that what the card showed is still true.

mod bots;
mod files;
mod hooks;
mod mcp;
mod providers;
mod system;
mod workspaces;

use aiden_app_proposals::{CommitResult, ProposalKind, Secrets};
use aiden_json::{Object, Value};

use super::host::Host;
use crate::app::App;

pub use hooks::scope_name as hook_scope_name;
pub use system::parse_shortcut;
pub use workspaces::update as update_workspace_list;

type Committed = Result<CommitResult, String>;

/// One approved change.
pub struct Approved {
    pub kind: ProposalKind,
    pub payload: Value,
    pub secrets: Secrets,
    /// Approved on a paired phone.
    pub remote: bool,
}

impl Approved {
    fn text(&self, name: &str) -> Option<&str> {
        self.payload.get(name).and_then(Value::as_str)
    }

    fn need(&self, name: &str) -> Result<&str, String> {
        self.text(name).filter(|text| !text.is_empty()).ok_or_else(|| "Invalid proposal payload.".to_owned())
    }

    fn flag(&self, name: &str) -> bool {
        self.payload.get(name) == Some(&Value::Bool(true))
    }

    fn object(&self, name: &str) -> Option<&Object> {
        self.payload.get(name).and_then(Value::as_object)
    }
}

/// The changes that wait for Git and apply themselves on the card's own thread; `None` for one that
/// belongs on the window.
pub fn off_window(host: &Host, change: &Approved) -> Option<Committed> {
    match change.kind {
        ProposalKind::WorkspaceWorktreeCreate => Some(workspaces::create_worktree(host, change)),
        ProposalKind::WorkspaceWorktreeRemove => Some(workspaces::remove_worktree(host, change)),
        _ => None,
    }
}

/// Applies an approved change.
pub fn apply(s: &mut App, change: &Approved) -> Committed {
    use ProposalKind as K;
    match change.kind {
        K::McpSave => mcp::save(s, change),
        K::McpEnable => mcp::enable(s, change),
        K::McpRemove => mcp::remove(s, change),
        K::ProviderSave => providers::save(s, change),
        K::ProviderRemove => providers::remove(s, change),
        K::ProviderSettings => providers::settings(s, change),
        K::WorkspaceAdd => workspaces::add(s, change),
        K::WorkspaceRemove => workspaces::remove(s, change),
        // [`off_window`] applies these.
        K::WorkspaceWorktreeCreate | K::WorkspaceWorktreeRemove => Err("Invalid proposal payload.".to_owned()),
        K::WorkspaceToggleMcp => workspaces::toggle(s, change),
        K::BotCreate => bots::create(s, change),
        K::BotMcpGrant => bots::grant(s, change),
        K::SkillPropose => files::skill(s, change),
        K::AgentPropose => files::automation(s, change),
        K::HookPropose => hooks::apply(s, change),
        K::SystemSpending => system::spending(s, change),
        K::SystemShortcut => system::shortcut(s, change),
        K::SystemWebSearch => system::web_search(s, change),
        K::SystemUpdateRestart => system::restart(s, change),
    }
}

fn done(message: impl Into<String>) -> Committed {
    Ok(CommitResult::new(message))
}

fn changed(what: &str, name: &str) -> String {
    format!("{what} \"{name}\" changed after this proposal was created. Ask for a fresh card.")
}

/// A stored workspace.
pub fn workspace_record(s: &App, id: &str) -> Result<Option<Value>, String> {
    s.services.stores.get_workspace(id).map_err(|error| error.to_string())
}

/// The folder of a workspace whose files may still be written, and its name.
fn writable_folder(s: &App, id: &str) -> Result<(String, String), String> {
    let gone = || "Workspace folder is no longer available or writable.".to_owned();
    let workspace = workspace_record(s, id)?.ok_or_else(gone)?;
    let text = |name: &str| workspace.get(name).and_then(Value::as_str).unwrap_or_default();
    let hidden = workspace.get("noWorkspace") == Some(&Value::Bool(true));
    if text("folderPath").is_empty() || hidden || text("permission") == "none" {
        return Err(gone());
    }
    Ok((text("folderPath").to_owned(), text("name").to_owned()))
}

pub fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}
