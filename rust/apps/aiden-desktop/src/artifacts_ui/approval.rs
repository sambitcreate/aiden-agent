//! What the person must see before a `workspace_artifact` call runs, and what their Allow covers
//! (`workspaceArtifactCallApproval` and `approvedWorkspaceArtifactCalls` in `llm-client.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_agent_core::AgentTool;
use aiden_approvals::approval_mode::{effective_approval_mode, workspace_approval_policy};
use aiden_approvals::run_approval::{ApprovalCeiling, LegacyAccess, legacy_access_of, with_approval_ceiling};
use aiden_artifacts::store::WorkspaceArtifactStoreOptions;
use aiden_artifacts::tool::{WorkspaceArtifactCallApproval, workspace_artifact_call_approval};
use aiden_artifacts::types::{WORKSPACE_ARTIFACT_TOOL_NAME, WorkspaceArtifactPermission};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};

use super::{DesktopArtifacts, find_workspace_in_local};

/// What the model hears when the page a card would name cannot be read.
const UNREADABLE: &str = "The artifact could not be read for approval.";

/// The artifact tool of one running turn. The tool holds it, so what its cards approved goes with the
/// turn.
pub(super) struct ArtifactTurn {
    pub workspace_id: String,
    pub has_folder: bool,
    /// The access the turn started with; its tool runs commands under it.
    pub permission: WorkspaceArtifactPermission,
    /// By tool call id, the digest of the commands an allowed card showed.
    approved: Mutex<HashMap<String, String>>,
}

impl ArtifactTurn {
    pub fn new(workspace_id: &str, has_folder: bool, permission: WorkspaceArtifactPermission) -> Arc<Self> {
        let workspace_id = workspace_id.to_owned();
        Arc::new(Self { workspace_id, has_folder, permission, approved: Mutex::default() })
    }

    /// `takeApprovedWorkspaceArtifactCall`: one card covers one call.
    pub fn take(&self, call_id: &str) -> Option<String> {
        self.approved.lock().unwrap_or_else(PoisonError::into_inner).remove(call_id)
    }
}

/// Each chat's running artifact tool, for as long as its turn holds it.
#[derive(Default)]
pub(super) struct ArtifactTurns(Mutex<HashMap<String, Weak<ArtifactTurn>>>);

impl ArtifactTurns {
    /// `chat_id`'s turn now starting, in place of the one before it.
    pub fn begin(&self, chat_id: &str, turn: &Arc<ArtifactTurn>) {
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, running| running.strong_count() > 0);
        turns.insert(chat_id.to_owned(), Arc::downgrade(turn));
    }

    fn of(&self, chat_id: &str) -> Option<Arc<ArtifactTurn>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id)?.upgrade()
    }
}

/// `legacyAccessOf(generationApprovalPolicy({ workspace, ceiling }))`: what a chat's turn may do with
/// the commands of a page, read from the saved settings now.
pub fn artifact_permission(
    stores: &PortableConfigStores,
    workspace_id: &str,
    ceiling: Option<&ApprovalCeiling>,
) -> WorkspaceArtifactPermission {
    let settings = stores.settings.load().ok();
    let global = effective_approval_mode(settings.as_ref().and_then(|doc| doc.get("settings")), true);
    // A workspace that cannot be read gives its commands nothing.
    let Some(workspace) = stores.local.load().ok().and_then(|doc| {
        let all = doc.get("workspaces")?.as_array()?;
        all.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(workspace_id)).cloned()
    }) else {
        return WorkspaceArtifactPermission::None;
    };
    match legacy_access_of(&with_approval_ceiling(workspace_approval_policy(Some(&workspace), global), ceiling)) {
        LegacyAccess::Full => WorkspaceArtifactPermission::Full,
        LegacyAccess::Ask => WorkspaceArtifactPermission::Ask,
        LegacyAccess::None => WorkspaceArtifactPermission::None,
    }
}

fn stricter(a: WorkspaceArtifactPermission, b: WorkspaceArtifactPermission) -> WorkspaceArtifactPermission {
    use WorkspaceArtifactPermission::{Ask, Full, None};
    match (a, b) {
        (None, _) | (_, None) => None,
        (Ask, _) | (_, Ask) => Ask,
        (Full, Full) => Full,
    }
}

impl DesktopArtifacts {
    /// What the card of this call says, before the gate decides. `None` for another tool; a card is
    /// needed when `required` is set. An error blocks the call: nobody can approve what cannot be read.
    pub fn review_call(
        &self,
        chat_id: &str,
        tool_name: &str,
        args: &Object,
        ceiling: Option<&ApprovalCeiling>,
    ) -> Result<Option<WorkspaceArtifactCallApproval>, String> {
        if tool_name != WORKSPACE_ARTIFACT_TOOL_NAME {
            return Ok(None);
        }
        let turn = self.turns.of(chat_id).ok_or(UNREADABLE)?;
        // Access that was narrowed while the reply runs counts at once.
        let permission = stricter(turn.permission, artifact_permission(&self.stores, &turn.workspace_id, ceiling));
        let args = serde_json::Value::from(&Value::Object(args.clone()));
        let approval =
            workspace_artifact_call_approval(&args, &turn.workspace_id, permission, turn.has_folder, &self.store);
        let approval = on_own_runtime(approval)
            .map_err(|error| if error.trim().is_empty() { UNREADABLE.to_owned() } else { error })?;
        Ok(Some(approval))
    }

    /// The card now shown for `call_id` names the commands of `digest`. The call runs only if the
    /// person allows it, and takes the digest first thing.
    pub fn pin_call(&self, chat_id: &str, call_id: &str, digest: Option<&str>) {
        let Some(turn) = self.turns.of(chat_id) else { return };
        let mut approved = turn.approved.lock().unwrap_or_else(PoisonError::into_inner);
        match digest {
            Some(digest) => approved.insert(call_id.to_owned(), digest.to_owned()),
            None => approved.remove(call_id),
        };
    }

    /// [`Self::build_tool`] for a turn that runs, whose cards [`Self::review_call`] writes.
    pub fn build_turn_tool(
        &self,
        workspace_id: &str,
        chat_id: &str,
        folder_path: Option<std::path::PathBuf>,
        ceiling: Option<&ApprovalCeiling>,
        runs: bool,
    ) -> Arc<dyn AgentTool> {
        let permission = artifact_permission(&self.stores, workspace_id, ceiling);
        let turn = ArtifactTurn::new(workspace_id, folder_path.is_some(), permission);
        if runs {
            self.turns.begin(chat_id, &turn);
        }
        self.build_tool(chat_id, folder_path, &turn)
    }
}

/// The store options of a profile, over its settings.
pub(super) fn store_options(user_data: &Path, stores: &Arc<PortableConfigStores>) -> WorkspaceArtifactStoreOptions {
    // The process keeps the store of a profile; the app's settings end with the app.
    let stores = Arc::downgrade(stores);
    WorkspaceArtifactStoreOptions::for_profile(
        user_data,
        Arc::new(move |workspace_id| {
            let stores = stores.upgrade().ok_or("The app is closed.")?;
            stores.local.load_shared().map_err(|error| error.to_string())?;
            Ok(find_workspace_in_local(&stores, workspace_id).and_then(|(folder, _)| folder))
        }),
    )
}

/// Runs a store call for synchronous code. Never `block_on` inside a caller's runtime: a call from
/// async code runs on its own thread.
pub(super) fn on_own_runtime<T: Send>(work: impl Future<Output = Result<T, String>> + Send) -> Result<T, String> {
    let run = move || {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string())?;
        runtime.block_on(work)
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| scope.spawn(run).join().unwrap_or_else(|_| Err("panicked".to_owned())))
    } else {
        run()
    }
}
