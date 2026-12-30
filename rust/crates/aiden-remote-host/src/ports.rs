//! The host's seams to the rest of Aiden. The remote host never depends on the agent, provider,
//! or limits crates: a desktop or `aiden serve` wires these ports to its own services.
//!
//! [`ChatStorePort`] and [`WorkspacesPort`] have real adapters here (over `aiden-chats` and the
//! `aiden-config` `config.json` store); the run-side ports ([`TurnPort`], [`ModelsPort`],
//! [`UsageReadPort`]) are implemented by the app, with deterministic fakes in [`fakes`].

use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};

use crate::app_proposals::CardAuthority;
use crate::error::{HostError, HostResult};
use crate::streams::StreamService;
use crate::util::BoxFut;

/// Chat persistence, as the remote host reads and appends to it.
pub trait ChatStorePort: Send + Sync {
    /// Index metadata for every listed chat (no transcripts).
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>>;
    /// One chat with its messages, or `None`.
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>>;
}

/// [`ChatStorePort`] over the shared `aiden-chats` store.
pub struct ChatStoreAdapter(pub Arc<aiden_chats::ChatStore>);

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl ChatStorePort for ChatStoreAdapter {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.0.list_summary_metadata().map_err(store_error)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.0.get(chat_id).map_err(store_error)
    }
}

/// A turn the phone asked to start.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRequest {
    /// Owning device.
    pub device_id: String,
    /// Chat.
    pub chat_id: String,
    /// Stream id the phone will follow.
    pub stream_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The user's message text.
    pub text: String,
}

/// Starts and stops generations (the desktop's chat orchestration).
pub trait TurnPort: Send + Sync {
    /// Starts a turn whose events the app publishes through the stream's owner.
    fn start_turn(&self, request: TurnRequest) -> BoxFut<'_, HostResult<()>>;
    /// Stops the generation owned by `owner_document_id`; `false` if none is registered yet.
    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool;
    /// Resolves a tool approval inside the run.
    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner_document_id: &str,
        scope: Option<ApprovalScope>,
    ) -> bool;
}

/// Approval answers, bound to the paired device (`POST /approvals/{id}/respond`,
/// `GET /streams/{id}/approval`).
pub trait ApprovalPort: Send + Sync {
    /// Responds by approval id.
    fn respond<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: ApprovalDecision,
        key: &'a str,
        scope: Option<ApprovalScope>,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// The stream's `{ approval }` view.
    fn view(&self, device_id: &str, stream_id: &str) -> HostResult<Value>;
}

impl ApprovalPort for StreamService {
    fn respond<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: ApprovalDecision,
        key: &'a str,
        scope: Option<ApprovalScope>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.respond_approval(device_id, approval_id, decision, key, scope))
    }

    fn view(&self, device_id: &str, stream_id: &str) -> HostResult<Value> {
        self.approval_view(device_id, stream_id)
    }
}

/// The model catalog as the phone may see it (display only: a list price never routes).
pub trait ModelsPort: Send + Sync {
    /// `{ models: [...] }` in the contract's `models` shape.
    fn list(&self) -> HostResult<Value>;

    /// The refusals `models.resolve(providerId, modelId, { allowExistingPinnedGemini })` makes
    /// beyond catalog membership: an agent-harness provider, and a new Google chat selection
    /// while Gemini is configured for transcription only. Default: none.
    fn refuse_selection(&self, _provider_id: &str, _allow_existing_pinned_gemini: bool) -> HostResult<()> {
        Ok(())
    }

    /// Why this model is not in [`Self::list`], when that is because this app can't send to it.
    /// Default: not known.
    fn unsupported(&self, _provider_id: &str, _model_id: Option<&str>) -> Option<String> {
        None
    }
}

/// Read-only workspaces.
pub trait WorkspacesPort: Send + Sync {
    /// Normalized workspaces from `config.json`.
    fn list(&self) -> HostResult<Vec<Value>>;
    /// One workspace.
    fn get(&self, workspace_id: &str) -> HostResult<Option<Value>> {
        Ok(self.list()?.into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id)))
    }
}

/// [`WorkspacesPort`] over the portable `config.json` store.
pub struct ConfigWorkspaces(pub Arc<aiden_config::stores::PortableConfigStores>);

impl WorkspacesPort for ConfigWorkspaces {
    fn list(&self) -> HostResult<Vec<Value>> {
        self.0.list_workspaces().map_err(store_error)
    }
}

/// Usage totals (read-only).
pub trait UsageReadPort: Send + Sync {
    /// The contract's `usage` section.
    fn summary(&self) -> HostResult<Value>;
}

/// A port the host has not wired (`aiden serve` without that surface).
pub fn unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden feature is unavailable.", 404)
}

/// Deterministic fakes for tests and headless hosts.
pub mod fakes {
    use std::sync::Mutex;

    use super::{
        ApprovalDecision, ApprovalScope, Arc, BoxFut, ChatStorePort, HostResult, ModelsPort, Object, TurnPort,
        TurnRequest, UsageReadPort, Value, WorkspacesPort,
    };

    /// In-memory chats in insertion order.
    #[derive(Default)]
    pub struct FakeChats(pub Mutex<Vec<Object>>);

    impl ChatStorePort for FakeChats {
        fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
            let chats = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(chats
                .iter()
                .map(|chat| {
                    let mut meta = chat.clone();
                    meta.remove("messages");
                    meta
                })
                .collect())
        }

        fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
            let chats = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(chats.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id)).cloned())
        }
    }

    /// Records turns, cancels and approvals.
    #[derive(Default)]
    pub struct FakeTurns {
        /// Started turns.
        pub started: Mutex<Vec<TurnRequest>>,
        /// `stream:owner` cancels.
        pub cancelled: Mutex<Vec<String>>,
        /// `approval:decision:scope` answers.
        pub approvals: Mutex<Vec<String>>,
    }

    impl TurnPort for FakeTurns {
        fn start_turn(&self, request: TurnRequest) -> BoxFut<'_, HostResult<()>> {
            self.started.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(request);
            Box::pin(async { Ok(()) })
        }

        fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
            self.cancelled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("{stream_id}:{owner_document_id}"));
            true
        }

        fn approve(
            &self,
            approval_id: &str,
            decision: ApprovalDecision,
            _owner: &str,
            scope: Option<ApprovalScope>,
        ) -> bool {
            let decision = if decision == ApprovalDecision::Allow { "allow" } else { "deny" };
            let scope = match scope {
                Some(ApprovalScope::Chat) => "chat",
                Some(ApprovalScope::Always) => "always",
                _ => "once",
            };
            self.approvals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("{approval_id}:{decision}:{scope}"));
            true
        }
    }

    /// A fixed JSON value for the catalog, workspaces, or usage ports.
    pub struct Fixed(pub Value);

    impl ModelsPort for Fixed {
        fn list(&self) -> HostResult<Value> {
            Ok(self.0.clone())
        }
    }

    impl UsageReadPort for Fixed {
        fn summary(&self) -> HostResult<Value> {
            Ok(self.0.clone())
        }
    }

    impl WorkspacesPort for Fixed {
        fn list(&self) -> HostResult<Vec<Value>> {
            Ok(self.0.as_array().cloned().unwrap_or_default())
        }
    }

    /// Wires a [`TurnPort`] into stream options' `cancel`/`approve` callbacks.
    pub fn stream_callbacks(
        turns: Arc<dyn TurnPort>,
    ) -> (crate::streams::service::CancelRun, crate::streams::service::ApproveRun) {
        let cancel_turns = Arc::clone(&turns);
        (
            Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
            Arc::new(move |id, decision, owner, scope| turns.approve(id, decision, owner, scope)),
        )
    }
}

/// Workspace creation, rename and deletion (`POST`/`PATCH`/`DELETE /workspaces`).
pub trait WorkspaceManagementPort: Send + Sync {
    /// `workspaces.create(deviceId, key, body, signal)`.
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `workspaces.update(id, revision, body)`.
    fn update(&self, workspace_id: &str, revision: &str, body: &Value) -> HostResult<Value>;
    /// `workspaces.remove(id, revision)`.
    fn remove(&self, workspace_id: &str, revision: &str) -> HostResult<()>;
    /// `workspaces.supportsClone`: a clone port is wired (the router advertises
    /// `workspace-clone-v1` to desktops). Defaults to no clone.
    fn supports_clone(&self) -> bool {
        false
    }
}

/// The folder browser (`/workspace-browser/*`), addressed by opaque locations.
pub trait WorkspaceBrowserPort: Send + Sync {
    /// `listRoots(deviceId)`.
    fn list_roots(&self, device_id: &str) -> HostResult<Value>;
    /// `listChildren(deviceId, location, cursor)`.
    fn list_children(&self, device_id: &str, location: &str, cursor: Option<&str>) -> HostResult<Value>;
    /// `createSelection(deviceId, location)`.
    fn create_selection(&self, device_id: &str, location: &str) -> HostResult<Value>;
}

/// Workspace files (`/workspaces/{id}/files`): opaque ids, versioned writes.
pub trait FilesPort: Send + Sync {
    /// `files.list(deviceId, workspaceId)`.
    fn list(&self, device_id: &str, workspace_id: &str) -> HostResult<Value>;
    /// `files.children(deviceId, workspaceId, directory, cursor)`; `None` when the host lacks it.
    fn children(
        &self,
        _device_id: &str,
        _workspace_id: &str,
        _directory: Option<&str>,
        _cursor: Option<&str>,
    ) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `files.read(deviceId, workspaceId, fileId)`.
    fn read(&self, device_id: &str, workspace_id: &str, file_id: &str) -> HostResult<Value>;
    /// `files.readByPath(deviceId, workspaceId, relativePath)`; `None` when the host lacks it.
    fn read_by_path(&self, _device_id: &str, _workspace_id: &str, _path: &str) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `files.write(deviceId, workspaceId, fileId, body)`.
    fn write(&self, device_id: &str, workspace_id: &str, file_id: &str, body: &Value) -> HostResult<Value>;
}

/// Workspace Git (`/workspaces/{id}/git/:action` and the confirmed managed worktree).
pub trait GitPort: Send + Sync {
    /// `git.review(deviceId, workspaceId)`.
    fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<Value>;
    /// `git.worktrees(deviceId, workspaceId)`.
    fn worktrees(&self, device_id: &str, workspace_id: &str) -> HostResult<Value>;
    /// `git.createWorktree(deviceId, workspaceId, key, body)`.
    fn create_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `git.deleteManagedWorktree(deviceId, workspaceId, revision, key, body)`.
    fn delete_managed_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        revision: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `git.diff(deviceId, workspaceId, body)` (`None` when the host does not serve it).
    fn diff(&self, _device_id: &str, _workspace_id: &str, _body: &Value) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `git.branches(deviceId, workspaceId)`.
    fn branches(&self, _device_id: &str, _workspace_id: &str) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `git.checkout(deviceId, workspaceId, key, body)`.
    fn checkout<'a>(
        &'a self,
        _device_id: &'a str,
        _workspace_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `git.createBranch(deviceId, workspaceId, key, body)`.
    fn create_branch<'a>(
        &'a self,
        _device_id: &'a str,
        _workspace_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `git.commit(deviceId, workspaceId, key, body)`.
    fn commit<'a>(
        &'a self,
        _device_id: &'a str,
        _workspace_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `git.pushCapability(deviceId, workspaceId)`.
    fn push_capability(&self, _device_id: &str, _workspace_id: &str) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `git.push(deviceId, workspaceId, key, body)`.
    fn push<'a>(
        &'a self,
        _device_id: &'a str,
        _workspace_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `git.compare(deviceId, workspaceId, body)`.
    fn compare(&self, _device_id: &str, _workspace_id: &str, _body: &Value) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `git.comparisonDiff(deviceId, workspaceId, body)`.
    fn comparison_diff(&self, _device_id: &str, _workspace_id: &str, _body: &Value) -> HostResult<Value> {
        Err(unavailable())
    }
}

/// Scheduled tasks over Remote (`/scheduled-tasks*`).
pub trait SchedulesPort: Send + Sync {
    /// `schedules.list(deviceId)`.
    fn list(&self, device_id: &str) -> HostResult<Value>;
    /// `schedules.scripts(deviceId, workspaceId)`.
    fn scripts(&self, device_id: &str, workspace_id: Option<&str>) -> HostResult<Value>;
    /// `schedules.mcpServers()`.
    fn mcp_servers(&self) -> HostResult<Value>;
    /// `schedules.create(deviceId, key, body)`.
    fn create<'a>(&'a self, device_id: &'a str, key: &'a str, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `schedules.pause`/`resume`/`run`/`update`/`remove` (`POST /scheduled-tasks/:id/:action`).
    fn action<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        action: &'a str,
        revision: &'a str,
        key: &'a str,
        body: Option<&'a Value>,
    ) -> BoxFut<'a, HostResult<ActionOutcome>>;
    /// `schedules.runs(taskId)`.
    fn runs(&self, task_id: &str) -> HostResult<Value>;
    /// `schedules.notifications(since)`: the feed after a strict `since` cursor.
    fn notifications(&self, _since: &str) -> HostResult<Value> {
        Err(unavailable())
    }
    // NOTE R-remote/F5: the rest of TS `AidenRemoteScheduleService` (revision 71 routes), all
    // defaulted; the `*_async` reads default to the sync ones so an async host can serve them.
    /// `schedules.list(deviceId)`, awaited.
    fn list_async<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { self.list(device_id) })
    }
    /// `schedules.scripts(deviceId, workspaceId)`, awaited.
    fn scripts_async<'a>(&'a self, device_id: &'a str, workspace_id: Option<&'a str>) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { self.scripts(device_id, workspace_id) })
    }
    /// `schedules.mcpServers()`, awaited.
    fn mcp_servers_async(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { self.mcp_servers() })
    }
    /// `schedules.runs(taskId)`, awaited.
    fn runs_async<'a>(&'a self, task_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { self.runs(task_id) })
    }
    /// `schedules.notifications(since)`, awaited.
    fn notifications_async<'a>(&'a self, since: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { self.notifications(since) })
    }
    /// `schedules.preview(body)` (`POST /scheduled-tasks/preview`).
    fn preview(&self, _body: &Value) -> HostResult<Value> {
        Err(unavailable())
    }
    /// `schedules.get(deviceId, taskId)`.
    fn get<'a>(&'a self, _device_id: &'a str, _task_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.update(deviceId, taskId, revision, body)`.
    fn update<'a>(
        &'a self,
        _device_id: &'a str,
        _task_id: &'a str,
        _revision: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.remove(taskId, revision)`.
    fn remove<'a>(&'a self, _task_id: &'a str, _revision: &'a str) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.settings()`.
    fn settings(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.updateSettings(revision, body)`.
    fn update_settings<'a>(&'a self, _revision: &'a str, _body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.supportsKeepAwake === true` (`/server/keep-awake` is `not_found` otherwise).
    fn supports_keep_awake(&self) -> bool {
        false
    }
    /// `schedules.keepAwake()`.
    fn keep_awake(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.updateKeepAwake(revision, body)`.
    fn update_keep_awake<'a>(&'a self, _revision: &'a str, _body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `schedules.list(deviceId, { includeTriggers })` (`?includeTriggers=1`).
    fn list_with_options<'a>(&'a self, device_id: &'a str, _include_triggers: bool) -> BoxFut<'a, HostResult<Value>> {
        self.list_async(device_id)
    }
    /// `schedules.get(deviceId, taskId, { includeTriggers })`.
    fn get_with_options<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        _include_triggers: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.get(device_id, task_id)
    }
    /// `schedules.runs(taskId, { includeTriggers })`.
    fn runs_with_options<'a>(&'a self, task_id: &'a str, _include_triggers: bool) -> BoxFut<'a, HostResult<Value>> {
        self.runs_async(task_id)
    }
    /// `schedules.remove(taskId, revision, { includeTriggers })`.
    fn remove_with_options<'a>(
        &'a self,
        task_id: &'a str,
        revision: &'a str,
        _include_triggers: bool,
    ) -> BoxFut<'a, HostResult<()>> {
        self.remove(task_id, revision)
    }
    /// `schedules.pause`/`resume`/`run` with `{ includeTriggers }`.
    fn action_with_options<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        action: &'a str,
        revision: &'a str,
        key: &'a str,
        _include_triggers: bool,
    ) -> BoxFut<'a, HostResult<ActionOutcome>> {
        self.action(device_id, task_id, action, revision, key, None)
    }
    /// `POST /scheduled-tasks/{taskId}/test-check`.
    fn test_check<'a>(&'a self, _device_id: &'a str, _task_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
}

/// A schedule action's outcome: an immediate body or an empty 204.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    /// A JSON body.
    Body(Value),
    /// `204 No Content`.
    Empty,
}

/// The Mac's approval mode and rules (`/approvals/*`), revision 61.
pub trait ApprovalSettingsPort: Send + Sync {
    /// `GET /approvals/mode`.
    fn mode(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `PUT /approvals/mode`.
    fn set_mode<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `GET /approvals/rules`.
    fn rules(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `POST /approvals/rules`.
    fn add_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `GET /approvals/rules/picker`.
    fn picker(&self) -> BoxFut<'_, HostResult<Value>>;
    /// `POST /approvals/rules/change`.
    fn change_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
    /// `POST /approvals/rules/remove`.
    fn remove_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>>;
}

/// Provider creation from a phone (`POST /providers`), revision 61.
pub trait ProvidersPort: Send + Sync {
    /// `providers.create(deviceId, key, body, admitted)`.
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        admitted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>>;
}

/// The desktop host feed (`GET /host/events`).
pub trait HostFeedPort: Send + Sync {
    /// `hostFeed.open(device, cursor, response)`: the frames to write, then end.
    fn open(&self, device_id: &str, bot_handoffs: bool, cursor: Option<&str>) -> HostResult<Vec<(u64, Value)>>;
}

/// Chat progress projections (`/chats/{id}/tasks`, `/agents`, the progress stream and agent
/// controls), contract revision 71+.
pub trait ChatProgressPort: Send + Sync {
    /// `taskSnapshot(deviceId, chatId)`; `None` when the host cannot project tasks.
    fn task_snapshot<'a>(&'a self, _device_id: &'a str, _chat_id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `agentRoster(deviceId, chatId, turnId, options)`; `None` when the host cannot project agents.
    fn agent_roster<'a>(
        &'a self,
        _asked: AgentRequest<'a>,
        _turn_id: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `openEvents(deviceId, chatId, after, granted, response)`: the frames to write.
    fn events(
        &self,
        _device_id: &str,
        _chat_id: &str,
        _after: u64,
        _grants: &[aiden_remote_proto::Capability],
    ) -> HostResult<Vec<(u64, Value)>> {
        Err(unavailable())
    }
    /// A live progress stream (the SSE `openEvents` cursor). `None` falls back to [`Self::events`].
    fn open_stream<'a>(
        &'a self,
        _device_id: &'a str,
        _chat_id: &'a str,
        _grants: &'a [aiden_remote_proto::Capability],
        _after: u64,
        _epoch: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Box<dyn crate::chat_progress::ProgressCursor>>>> {
        Box::pin(async { Ok(None) })
    }
    /// `supportsAgentInterrupt`: whether a stop reaches a run (`chat-agent-interrupt-v1`).
    fn supports_agent_interrupt(&self) -> bool {
        false
    }
    /// `interruptAgent(deviceId, chatId, agentId, options)`; `None` when not wired.
    fn interrupt_agent<'a>(&'a self, _target: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `steerAgent(deviceId, chatId, agentId, instruction, options)`.
    fn steer_agent<'a>(
        &'a self,
        _target: AgentRequest<'a>,
        _instruction: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `retryAgent(deviceId, chatId, agentId, options)`.
    fn retry_agent<'a>(&'a self, _target: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `detachAgent(deviceId, chatId, agentId, options)`.
    fn detach_agent<'a>(&'a self, _target: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `discardAgentWorktree(deviceId, chatId, agentId, confirmed, options)`.
    fn discard_agent_worktree<'a>(
        &'a self,
        _target: AgentRequest<'a>,
        _confirmed: bool,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `answerAgentQuestion(deviceId, chatId, agentId, questionId, reply, options)`.
    fn answer_agent_question<'a>(
        &'a self,
        _target: AgentRequest<'a>,
        _question_id: &'a str,
        _reply: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
    /// `resumeWorkflow(deviceId, chatId, workflowId, options)`; the target's agent id is unused.
    fn resume_workflow<'a>(
        &'a self,
        _asked: AgentRequest<'a>,
        _workflow_id: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async { Ok(None) })
    }
}

/// Who asks about a delegated agent, and which one. The grants decide which revision's fields
/// (worktrees, background runs, questions, usage, workflows...) the reply may carry
/// (`agentRosterOptions(device, dependencies)`).
#[derive(Clone, Copy)]
pub struct AgentRequest<'a> {
    pub device_id: &'a str,
    pub chat_id: &'a str,
    /// Empty where the route names no agent (the roster and a workflow's resume).
    pub agent_id: &'a str,
    pub grants: &'a [aiden_remote_proto::Capability],
}

/// Host run streams and controls (`/runs/*`, `/chats/{id}/runs/current/events`), contract
/// revision 19 (desktop controllers) and 24 (phones). A host that wires it serves run observation
/// and control for every live run on the computer, whichever window or device started it.
pub trait HostRunsPort: Send + Sync {
    /// The journal's epoch (`registry.epoch`, `aiden-run-epoch`).
    fn epoch(&self) -> String;
    /// `chatIdForRun`.
    fn chat_id_for_run(&self, _run_id: &str) -> HostResult<String> {
        Err(unavailable())
    }
    /// `currentRunId(chatId)`.
    fn current_run_id(&self, _chat_id: &str) -> HostResult<String> {
        Err(unavailable())
    }
    /// `isRunActive(runId)`: whether the run exists and hasn't ended.
    fn is_run_active(&self, _run_id: &str) -> bool {
        true
    }
    /// `currentPendingPrompt(chatId, device)`.
    fn current_pending_prompt(
        &self,
        _chat_id: &str,
        _device: &crate::host_runs::RunDevice,
    ) -> HostResult<aiden_remote_proto::seamless_sync::CurrentRunPromptProjection> {
        Err(unavailable())
    }
    /// `openRunEvents(device, runId, after, checkpoint)`.
    fn open_events(
        &self,
        _device: &crate::host_runs::RunDevice,
        _run_id: &str,
        _after: u64,
        _checkpoint: bool,
    ) -> HostResult<crate::host_runs::HostRunCursor> {
        Err(unavailable())
    }
    /// `cancel(deviceId, runId, key, access)`.
    fn cancel<'a>(
        &'a self,
        _device_id: &'a str,
        _run_id: &'a str,
        _key: &'a str,
        _access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `respondApproval(deviceId, runId, approvalId, body, key, access, { phoneScoped })`.
    #[allow(clippy::too_many_arguments, reason = "mirrors the TS method signature")]
    fn respond_approval<'a>(
        &'a self,
        _device: &'a crate::host_runs::RunDevice,
        _run_id: &'a str,
        _approval_id: &'a str,
        _body: &'a Value,
        _key: &'a str,
        _access: crate::host_runs::RunChatAccess,
        _phone_scoped: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `respondQuestion(deviceId, runId, promptId, body, key, access)`.
    fn respond_question<'a>(
        &'a self,
        _device_id: &'a str,
        _run_id: &'a str,
        _prompt_id: &'a str,
        _body: &'a Value,
        _key: &'a str,
        _access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `submitInput(deviceId, runId, body, key, access)`.
    fn submit_input<'a>(
        &'a self,
        _device_id: &'a str,
        _run_id: &'a str,
        _body: &'a Value,
        _key: &'a str,
        _access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async { Err(unavailable()) })
    }
    /// `revokeDevice`: close the device's run streams; never cancels a run.
    fn revoke_device(&self, _device_id: &str) {}
}

impl HostRunsPort for crate::host_runs::HostRunService {
    fn epoch(&self) -> String {
        crate::host_runs::HostRunService::registry(self).epoch().to_owned()
    }

    fn chat_id_for_run(&self, run_id: &str) -> HostResult<String> {
        crate::host_runs::HostRunService::chat_id_for_run(self, run_id)
    }

    fn current_run_id(&self, chat_id: &str) -> HostResult<String> {
        crate::host_runs::HostRunService::current_run_id(self, chat_id)
    }

    fn is_run_active(&self, run_id: &str) -> bool {
        self.registry().summary(run_id).is_some_and(|summary| !summary.state.is_terminal())
    }

    fn current_pending_prompt(
        &self,
        chat_id: &str,
        device: &crate::host_runs::RunDevice,
    ) -> HostResult<aiden_remote_proto::seamless_sync::CurrentRunPromptProjection> {
        Ok(crate::host_runs::HostRunService::current_pending_prompt(self, chat_id, device))
    }

    fn open_events(
        &self,
        device: &crate::host_runs::RunDevice,
        run_id: &str,
        after: u64,
        checkpoint: bool,
    ) -> HostResult<crate::host_runs::HostRunCursor> {
        #[allow(clippy::cast_precision_loss, reason = "event sequence numbers are small integers")]
        let after = after as f64;
        crate::host_runs::HostRunService::open_run_events(self, device, run_id, after, None, checkpoint)
    }

    fn cancel<'a>(
        &'a self,
        device_id: &'a str,
        run_id: &'a str,
        key: &'a str,
        access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(crate::host_runs::HostRunService::cancel(self, device_id, run_id, key, access))
    }

    fn respond_approval<'a>(
        &'a self,
        device: &'a crate::host_runs::RunDevice,
        run_id: &'a str,
        approval_id: &'a str,
        body: &'a Value,
        key: &'a str,
        access: crate::host_runs::RunChatAccess,
        phone_scoped: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(crate::host_runs::HostRunService::respond_approval(
            self,
            device,
            run_id,
            approval_id,
            body,
            key,
            access,
            phone_scoped,
        ))
    }

    fn respond_question<'a>(
        &'a self,
        device_id: &'a str,
        run_id: &'a str,
        prompt_id: &'a str,
        body: &'a Value,
        key: &'a str,
        access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(crate::host_runs::HostRunService::respond_question(
            self, device_id, run_id, prompt_id, body, key, access,
        ))
    }

    fn submit_input<'a>(
        &'a self,
        device_id: &'a str,
        run_id: &'a str,
        body: &'a Value,
        key: &'a str,
        access: crate::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(crate::host_runs::HostRunService::submit_input(self, device_id, run_id, body, key, access))
    }

    fn revoke_device(&self, device_id: &str) {
        crate::host_runs::HostRunService::revoke_device(self, device_id);
    }
}

/// Background jobs a chat's turns started (`/chats/{chatId}/jobs`), revision 49.
pub trait BackgroundJobsPort: Send + Sync {
    /// `backgroundJobs.list(chatId)`: the projected, ordered `{ jobs }` body.
    fn list(&self, chat_id: &str) -> HostResult<Value>;
    /// `backgroundJobs.stop(chatId, jobId)`: the refreshed `{ jobs }` body.
    fn stop<'a>(&'a self, chat_id: &'a str, job_id: &'a str) -> BoxFut<'a, HostResult<Value>>;
}

/// Chat UI panels (`/chats/{chatId}/controls/{panelId}`), revision 32.
pub trait AppControlsPort: Send + Sync {
    /// `appControls.enabled()`: the person allows paired-device controls right now.
    fn enabled(&self) -> BoxFut<'_, bool>;
    /// Whether the controls are offered right now. A host whose consent is fixed at start leaves
    /// this alone.
    fn offered(&self) -> bool {
        true
    }
    /// `appControls.get(authority, chatId, panelId)`.
    fn get(&self, authority: &CardAuthority, chat_id: &str, panel_id: &str) -> HostResult<Value>;
    /// `appControls.apply(authority, chatId, panelId, body)`.
    fn apply<'a>(
        &'a self,
        authority: &'a CardAuthority,
        chat_id: &'a str,
        panel_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>>;
}
