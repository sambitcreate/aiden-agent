//! What approving a card does (`app-proposals/service-main.ts`).
//!
//! Each change runs through the same code Settings uses, on the window's thread unless it takes long
//! ([`apply_here`]), and checks again that what the card showed is still true.

mod bots;
mod files;
mod hooks;
mod mcp;
mod providers;
mod system;
mod workspaces;

use aiden_app_proposals::{CommitResult, IsCurrent, ProposalKind, Secrets};
use aiden_json::{Object, Value};

use super::host::Host;
use crate::app::App;

pub use hooks::scope_name as hook_scope_name;
pub use system::parse_shortcut;
pub use workspaces::update as update_workspace_list;

type Committed = Result<CommitResult, String>;

/// One approved change.
#[derive(Clone)]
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

/// Applies a change that takes its own time on the calling worker; `None` when [`apply`] does it.
pub fn apply_here(host: &Host, change: &Approved, is_current: &IsCurrent) -> Option<Committed> {
    match change.kind {
        ProposalKind::WorkspaceRemove => Some(workspaces::remove(host, change, is_current)),
        ProposalKind::WorkspaceWorktreeCreate => Some(workspaces::create_worktree(host, change)),
        ProposalKind::WorkspaceWorktreeRemove => Some(workspaces::remove_worktree(host, change)),
        ProposalKind::BotCreate => Some(bots::create(host, change, is_current)),
        ProposalKind::BotMcpGrant => Some(bots::grant(host, change, is_current)),
        ProposalKind::SystemUpdateRestart => system::install_package_update(host, change),
        _ => None,
    }
}

/// Applies an approved change on the window's thread.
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
        K::WorkspaceToggleMcp => workspaces::toggle(s, change),
        K::SkillPropose => files::skill(s, change),
        K::AgentPropose => files::automation(s, change),
        K::HookPropose => hooks::apply(s, change),
        K::SystemSpending => system::spending(s, change),
        K::SystemShortcut => system::shortcut(s, change),
        K::SystemWebSearch => system::web_search(s, change),
        K::SystemUpdateRestart => system::restart(s, change),
        K::WorkspaceRemove
        | K::WorkspaceWorktreeCreate
        | K::WorkspaceWorktreeRemove
        | K::BotCreate
        | K::BotMcpGrant => Err("Invalid proposal payload.".to_owned()),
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
