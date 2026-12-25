//! `aiden_manage_workspaces` (`workspace-manage-tool.ts`): workspaces and managed worktrees.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use aiden_app_proposals::{CreateProposal, DetailRow, ProposalKind};
use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Value, json, to_value};
use aiden_tools::seam::ToolSpec;
use serde::Serialize;

use super::chats::Privilege;
use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_manage_workspaces";
/// Its `load_tools` line.
pub const SUMMARY: &str = "List/switch workspaces & git worktrees, disable workspace MCPs/skills, or propose adding/removing workspaces & worktrees.";

const CANCELLED: &str = "Workspace management request was cancelled.";

/// `WorkspaceSummaryItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs, reason = "the workspace's own fields")]
pub struct ManagedWorkspace {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    pub permission: Privilege,
    pub is_managed_worktree: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    pub disabled_mcp_server_ids: Vec<String>,
    pub disabled_skills: Vec<String>,
}

/// `WorktreeSafetyStatus`: work that removing a worktree would lose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(missing_docs, reason = "named after what they hold")]
pub struct WorktreeSafety {
    pub dirty: bool,
    pub uncommitted: usize,
    pub unpushed: usize,
    pub check_failed: bool,
}

/// What a workspace can turn off for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// An MCP server, by id.
    Mcp,
    /// A skill, by name.
    Skill,
}

impl Capability {
    /// The stored `capabilityKind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Skill => "skill",
        }
    }
}

/// What the tool needs from the app.
pub trait WorkspaceManagePort: Send + Sync {
    /// Every workspace.
    fn list(&self) -> Result<Vec<ManagedWorkspace>, String>;
    /// One workspace.
    fn workspace(&self, id: &str) -> Result<Option<ManagedWorkspace>, String>;
    /// `{ status: "opened" | "blocked" | "unavailable" }`.
    fn switch(&self, id: &str, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// `{ path, branch?, head?, isMain? }` per worktree.
    fn worktrees(&self, workspace_id: &str, signal: Option<&AbortSignal>) -> Result<Vec<Value>, String>;
    /// What removing a managed worktree would lose; `None` when it cannot be told.
    fn worktree_safety(
        &self,
        workspace_id: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<WorktreeSafety>, String>;
    /// `{ disabled, workspaceId, targetId }`.
    fn disable(&self, workspace_id: &str, kind: Capability, target: &str) -> Result<Value, String>;
}

const SYSTEM_FOLDERS: &[&str] = &[
    "/etc",
    "/private/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/var",
    "/private/var",
    "/System",
    "/Library",
    "/Applications",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/root",
    "/run",
    "/lib",
    "/lib64",
    "/private/tmp",
];

const BLOCKED_ROOTS: &[&str] = &["/", "/Users", "/home", "/Volumes", "/tmp", "/private"];

const PRIVATE_HOME_FOLDERS: &[&str] = &[
    ".aiden",
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".config",
    ".npm",
    ".azure",
    ".gcloud",
    ".gcp",
    ".claude",
    ".codex",
    ".cursor",
    ".gemini",
    ".local",
    ".password-store",
    "Library",
];

/// `path.normalize` for an absolute path, without a trailing slash.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

/// The path as the file system compares it: macOS ignores case.
fn comparable(path: &Path) -> PathBuf {
    let path = normalize(path);
    if cfg!(target_os = "macos") { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path }
}

fn is_inside(candidate: &Path, root: &Path) -> bool {
    let (candidate, root) = (comparable(candidate), comparable(root));
    if root == Path::new("/") { candidate == root } else { candidate.starts_with(root) }
}

/// `assertSafeWorkspaceFolderPath`: an absolute folder that is not a system, secret or Aiden folder
/// and does not hold one. Lexical only, so a proposal never tells the model whether a path exists;
/// approving checks the real path again.
pub fn assert_safe_workspace_folder(raw: &str, home: Option<&Path>, blocked: &[PathBuf]) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Provide a valid absolute folder path.".to_owned());
    }
    if !Path::new(trimmed).is_absolute() {
        return Err("Workspace folder path must be an absolute path.".to_owned());
    }
    let folder = normalize(Path::new(trimmed));
    let in_home = |names: &[&str]| -> Vec<PathBuf> {
        home.map(|home| names.iter().map(|name| home.join(name)).collect()).unwrap_or_default()
    };
    let blocked_here = BLOCKED_ROOTS.iter().any(|root| comparable(Path::new(root)) == comparable(&folder))
        || SYSTEM_FOLDERS.iter().any(|root| is_inside(&folder, Path::new(root)))
        || in_home(PRIVATE_HOME_FOLDERS).iter().chain(blocked).any(|root| is_inside(&folder, root));
    if blocked_here {
        return Err(format!("Protected directory \"{}\" cannot be added as a workspace.", folder.display()));
    }
    if in_home(&[".ssh", ".aiden"]).iter().chain(blocked).any(|root| is_inside(root, &folder)) {
        return Err(format!(
            "Protected directory \"{}\" contains sensitive credentials or Aiden data and cannot be added as a workspace.",
            folder.display()
        ));
    }
    Ok(folder)
}

/// `assertSafeGitRef`: a name that can never be read as a git option or a revision expression.
pub fn assert_safe_git_ref(raw: &str, label: &str) -> Result<String, String> {
    let name = raw.trim();
    let safe = (1..=160).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//");
    if safe { Ok(name.to_owned()) } else { Err(format!("Invalid git {label}: \"{raw}\".")) }
}

/// Where this computer keeps what must never become a workspace.
#[derive(Debug, Clone, Default)]
pub struct FolderRules {
    /// The person's home folder.
    pub home: Option<PathBuf>,
    /// Aiden's own data folders.
    pub blocked: Vec<PathBuf>,
}

struct Tool {
    turn: Arc<ProposalTurn>,
    privilege: Privilege,
    rules: FolderRules,
    port: Arc<dyn WorkspaceManagePort>,
}

impl Tool {
    fn allowed(&self, id: &str) -> Result<ManagedWorkspace, String> {
        let workspace = self.port.workspace(id)?.ok_or_else(|| format!("Workspace \"{id}\" was not found."))?;
        if !self.privilege.may_reach(workspace.permission) {
            return Err(format!(
                "Workspace \"{}\" has higher permissions than this chat and cannot be accessed here.",
                workspace.name
            ));
        }
        Ok(workspace)
    }

    /// The named workspace, or this chat's own.
    fn target(&self, call: &Call<'_>, missing: &str) -> Result<ManagedWorkspace, String> {
        let id = call.text("workspaceId").or_else(|| self.turn.workspace_id()).ok_or_else(|| missing.to_owned())?;
        self.allowed(id)
    }

    fn show(&self, card: CreateProposal, workspace: Option<&str>) -> Outcome {
        let view = self.turn.present(card)?;
        let shown = Record::default().with("status", "proposal_shown").with("proposalId", view.id);
        Ok(answer(&shown.maybe("workspaceId", workspace).build()))
    }

    fn run(&self, call: &Call<'_>) -> Outcome {
        const INSIDE: &str = "Provide workspaceId or run inside a workspace.";
        match call.text("action") {
            Some("list") => {
                let all = self.port.list()?;
                let reachable = all.iter().filter(|workspace| self.privilege.may_reach(workspace.permission));
                let workspaces: Vec<Value> = reachable.filter_map(|workspace| to_value(workspace).ok()).collect();
                Ok(answer(&json!({ "workspaces": workspaces })))
            }
            Some("switch") => {
                let workspace = self.allowed(call.need("workspaceId", "Provide workspaceId to switch to.")?)?;
                let outcome = self.port.switch(&workspace.id, call.signal)?;
                let status = outcome.get("status").cloned();
                let out = Record::default().with("workspaceId", workspace.id).with("name", workspace.name);
                Ok(answer(&out.maybe("status", status).build()))
            }
            Some("worktree_list") => {
                let workspace = self.target(call, "No active workspace to list git worktrees for.")?;
                let worktrees = self.port.worktrees(&workspace.id, call.signal)?;
                Ok(answer(&json!({ "workspaceId": workspace.id, "worktrees": worktrees })))
            }
            Some(action @ ("disable_workspace_mcp" | "disable_workspace_skill")) => {
                let workspace = self.target(call, INSIDE)?;
                let target = call.need("targetId", "Provide targetId (MCP server ID or skill name).")?;
                let kind = if action.ends_with("mcp") { Capability::Mcp } else { Capability::Skill };
                Ok(answer(&self.port.disable(&workspace.id, kind, target)?))
            }
            Some("propose_add_folder") => self.propose_add(call),
            Some("propose_remove") => self.propose_remove(call),
            Some("propose_worktree_create") => self.propose_worktree(call),
            Some("propose_worktree_remove") => self.propose_worktree_remove(call),
            Some("propose_enable_workspace_mcp") => self.propose_enable(call, Capability::Mcp),
            Some("propose_enable_workspace_skill") => self.propose_enable(call, Capability::Skill),
            _ => Err("Unsupported aiden_manage_workspaces action.".to_owned()),
        }
    }

    fn propose_add(&self, call: &Call<'_>) -> Outcome {
        let raw = call.need("folderPath", "Provide an absolute folderPath to add.")?;
        self.turn.can_present()?;
        let folder = assert_safe_workspace_folder(raw, self.rules.home.as_deref(), &self.rules.blocked)?;
        let own_name = folder.file_name().map(|name| name.to_string_lossy().into_owned());
        let name = call.text("name").map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);
        let name = name.or(own_name).unwrap_or_else(|| "Workspace".to_owned());
        let folder = folder.to_string_lossy();
        let mut card = self.turn.draft(
            ProposalKind::WorkspaceAdd,
            format!("Add Workspace: {name}"),
            "Register folder as a workspace starting in Ask First permission.",
            json!({ "folderPath": folder, "name": name }),
        );
        card.details = vec![
            DetailRow::new("Name", name),
            DetailRow::mono("Folder", folder),
            DetailRow::new("Permission", "Ask first (safest default)"),
        ];
        card.approve_label = Some("Add Workspace".to_owned());
        self.show(card, None)
    }

    fn propose_remove(&self, call: &Call<'_>) -> Outcome {
        let id = call.need("workspaceId", "Provide workspaceId to remove.")?;
        self.turn.can_present()?;
        if id == "default" {
            return Err("The default workspace cannot be removed.".to_owned());
        }
        let ManagedWorkspace { id, name, folder_path, is_managed_worktree, .. } = self.allowed(id)?;
        if is_managed_worktree {
            return Err(format!(
                "\"{name}\" is an Aiden-managed git worktree. Use action \"propose_worktree_remove\" instead."
            ));
        }
        let mut card = self.turn.draft(
            ProposalKind::WorkspaceRemove,
            format!("Remove Workspace: {name}"),
            format!("Remove \"{name}\" from Aiden. Your files on disk are not deleted."),
            json!({ "workspaceId": id }),
        );
        card.details = vec![DetailRow::new("Workspace", name)];
        card.details.extend(folder_path.map(|folder| DetailRow::mono("Folder", folder)));
        card.approve_label = Some("Remove Workspace".to_owned());
        self.show(card, Some(&id))
    }

    fn propose_worktree(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let source = self.target(call, "Provide workspaceId or run inside a git workspace.")?;
        if source.folder_path.is_none() {
            return Err("Worktrees can only be created from a folder-backed git workspace.".to_owned());
        }
        let git_ref = |name: &str| {
            call.text(name).filter(|text| !text.is_empty()).map(|raw| assert_safe_git_ref(raw, name)).transpose()
        };
        let (branch, base) = (git_ref("branch")?, git_ref("baseRef")?);
        let name = call.text("name").map(str::trim).filter(|name| !name.is_empty());
        let payload = Record::default()
            .with("sourceWorkspaceId", source.id)
            .maybe("branch", branch.as_deref())
            .maybe("baseRef", base.as_deref())
            .maybe("name", name)
            .build();
        let title = match &branch {
            Some(branch) => format!("Create Worktree: {branch}"),
            None => format!("Create Worktree from {}", source.name),
        };
        let summary = format!("Provision an isolated git worktree workspace from \"{}\".", source.name);
        let mut card = self.turn.draft(ProposalKind::WorkspaceWorktreeCreate, title, summary, payload);
        // The new workspace gets this name. Main's card leaves it out.
        card.details = name.map(|name| DetailRow::new("Name", name)).into_iter().collect();
        card.details.extend([
            DetailRow::new("Source workspace", source.name),
            DetailRow::mono("Branch", branch.as_deref().unwrap_or("(auto-generated)")),
        ]);
        card.details.extend(base.map(|base| DetailRow::mono("Base ref", base)));
        card.approve_label = Some("Create Worktree".to_owned());
        self.show(card, None)
    }

    fn propose_worktree_remove(&self, call: &Call<'_>) -> Outcome {
        let id = call.need("workspaceId", "Provide the managed worktree workspaceId to remove.")?;
        self.turn.can_present()?;
        let ManagedWorkspace { id, name, folder_path, is_managed_worktree, worktree_branch, .. } = self.allowed(id)?;
        if !is_managed_worktree {
            return Err(format!(
                "\"{name}\" is not an Aiden-managed worktree. Use propose_remove to unlink a regular workspace."
            ));
        }
        let safety = self.port.worktree_safety(&id, call.signal)?;
        call.check()?;
        let mut warnings = Vec::new();
        match safety {
            Some(safety) if !safety.check_failed => {
                if safety.dirty {
                    warnings.push(format!("This worktree has {} uncommitted change(s).", safety.uncommitted));
                }
                if safety.unpushed > 0 {
                    warnings
                        .push(format!("Branch has {} unpushed commit(s) that may not be merged yet.", safety.unpushed));
                }
            }
            _ => warnings.push(
                "Could not verify uncommitted changes or unpushed commits; inspect this worktree before removing."
                    .to_owned(),
            ),
        }
        let mut card = self.turn.draft(
            ProposalKind::WorkspaceWorktreeRemove,
            format!("Remove Worktree: {name}"),
            format!("Delete Aiden-managed worktree \"{name}\" and clean up its checkout."),
            json!({ "workspaceId": id }),
        );
        card.details = vec![DetailRow::new("Worktree", name)];
        card.details.extend(worktree_branch.map(|branch| DetailRow::mono("Branch", branch)));
        card.details.extend(folder_path.map(|folder| DetailRow::mono("Path", folder)));
        card.warnings = warnings;
        card.approve_label = Some("Remove Worktree".to_owned());
        self.show(card, Some(&id))
    }

    fn propose_enable(&self, call: &Call<'_>, kind: Capability) -> Outcome {
        let target = call.need("targetId", "Provide targetId to enable.")?;
        self.turn.can_present()?;
        let ManagedWorkspace { id, name, .. } = self.target(call, "Provide workspaceId or run inside a workspace.")?;
        let (short, long) = match kind {
            Capability::Mcp => ("MCP", "MCP server"),
            Capability::Skill => ("Skill", "Skill"),
        };
        let mut card = self.turn.draft(
            ProposalKind::WorkspaceToggleMcp,
            format!("Enable {short} in {name}"),
            format!("Re-enable \"{target}\" for workspace \"{name}\"."),
            json!({ "workspaceId": id, "capabilityKind": kind.as_str(), "targetId": target, "enabled": true }),
        );
        card.details = vec![DetailRow::new("Workspace", name), DetailRow::mono(long, target)];
        card.approve_label = Some("Enable".to_owned());
        self.show(card, None)
    }
}

/// `createAidenManageWorkspacesTool`.
pub fn aiden_manage_workspaces_tool(
    turn: Arc<ProposalTurn>,
    privilege: Privilege,
    rules: FolderRules,
    port: Arc<dyn WorkspaceManagePort>,
) -> ToolSpec {
    let state = Tool { turn, privilege, rules, port };
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&[
                "list",
                "switch",
                "worktree_list",
                "disable_workspace_mcp",
                "disable_workspace_skill",
                "propose_add_folder",
                "propose_remove",
                "propose_worktree_create",
                "propose_worktree_remove",
                "propose_enable_workspace_mcp",
                "propose_enable_workspace_skill",
            ]),
        )],
        &[
            ("workspaceId", schema::text(1, 128)),
            ("folderPath", schema::text(1, 1024)),
            ("name", schema::text(1, 120)),
            ("branch", schema::text(1, 160)),
            ("baseRef", schema::text(1, 160)),
            ("targetId", schema::text(1, 200)),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Manage workspaces & worktrees",
            description: "List workspaces/git worktrees, switch workspaces, disable an MCP or skill in a workspace immediately, or propose adding a folder workspace (starts in Ask permission), removing a workspace record, creating/removing a managed git worktree, or re-enabling a workspace MCP/skill via a 1-click card.".to_owned(),
            parameters,
            cancelled: CANCELLED,
        },
        move |call| state.run(call),
    )
}
