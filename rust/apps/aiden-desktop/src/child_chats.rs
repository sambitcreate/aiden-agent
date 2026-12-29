//! Desktop wiring for Chats that run other chats (`main/services/chat-orchestration/child-chats-main.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_approvals::approval_mode::WorkspaceApprovalPolicy;
use aiden_approvals::run_approval::{RunApprovalPorts, approval_ceiling_of, current_workspace_approval};
use aiden_chat_orchestration::child_chats::audience::chat_audience_lead;
use aiden_chat_orchestration::child_chats::bot_lead::{
    BotStartPlacePorts, BotStartWorkspace, bot_lead_ceiling, bot_start_place,
};
use aiden_chat_orchestration::child_chats::completion_delivery::{
    BotChatEndingDelivery, ChildChatCompletionDeps, ChildChatCompletions, ChildCompletionNoticePost,
    CompletionNoticeOutcome, TokioCompletionTimerScheduler,
};
use aiden_chat_orchestration::child_chats::links::{ChatLinkStore, FileChatLinkStorage};
use aiden_chat_orchestration::child_chats::run_core::{
    ChatRunCoreServices, PendingApprovalSummary, RunCoreError, RunMessageProjection, StreamState, StreamStatus,
    WatchEvent, WatchGuard,
};
use aiden_chat_orchestration::child_chats::service::{
    ChildChatError, ChildChatLead, ChildChatServices, ChildChats, ChildChatsDeps, ChildWorktreeOptions,
    CreatedChildChat, MovedWorktreeChat, StartedChildTurn, SubmitInputOutcome,
};
use aiden_chats::{ChatStore, NewChat};
use aiden_config::PortableConfigStores;
use aiden_extensions::chat_turn_tool_policy::chat_turn_args_tool_refusal;
use aiden_feature_composer::StartedChatsChipState;
use aiden_generation_core::contracts::RunInputMode;
use aiden_json::{Object, Value};
use aiden_shared::child_chats::StartedChatView;
use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::worktree_delete::discard_unused_worktree;

/// Events posted from async `ChildChats` / `ChildChatCompletions` work onto the desktop UI loop.
#[derive(Debug)]
pub enum ChildChatEvent {
    StartTurn {
        chat_id: String,
        text: String,
        reply: oneshot::Sender<Result<String, String>>,
    },
    /// `streams.cancel`: answers `Ok(true)` when the run was live and was asked to stop.
    CancelTurn {
        chat_id: String,
        run_id: String,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    /// `streams.submitInput`: steer or queue the lead's message into the started chat's running turn.
    SubmitInput {
        chat_id: String,
        run_id: String,
        mode: RunInputMode,
        text: String,
        reply: oneshot::Sender<SubmitInputOutcome>,
    },
    DeliverNotice {
        post: ChildCompletionNoticePost,
        reply: oneshot::Sender<CompletionNoticeOutcome>,
    },
    Changed {
        lead_chat_id: String,
    },
    ViewsLoaded {
        lead_chat_id: String,
        views: Vec<StartedChatView>,
    },
    StopSettled {
        lead_chat_id: String,
        ids: Vec<String>,
        error: Option<String>,
    },
}

/// UI state on [`App`] for the open chat's Started Chats chip.
#[derive(Debug, Default)]
pub struct ChildChatsUiState {
    pub chip: StartedChatsChipState,
    pub views: Vec<StartedChatView>,
    pub lead_chat_id: Option<String>,
}

struct TrackedChildRun {
    owner: String,
    chat_id: String,
    state: StreamState,
    approval: Option<PendingApprovalSummary>,
    question: bool,
}

/// Run watchers per run id: `(watcher id, callback)`.
type WatcherMap = HashMap<String, Vec<(usize, Arc<dyn Fn(WatchEvent) + Send + Sync>)>>;

#[derive(Default)]
pub struct DesktopChildRuns {
    runs: Mutex<HashMap<String, TrackedChildRun>>,
    by_chat: Mutex<HashMap<String, String>>,
    watchers: Arc<Mutex<WatcherMap>>,
    next_watcher: AtomicUsize,
}

impl DesktopChildRuns {
    pub fn register(&self, owner: &str, chat_id: &str, run_id: &str) {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner).insert(
            run_id.to_owned(),
            TrackedChildRun {
                owner: owner.to_owned(),
                chat_id: chat_id.to_owned(),
                state: StreamState::Streaming,
                approval: None,
                question: false,
            },
        );
        self.by_chat.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.to_owned(), run_id.to_owned());
    }

    pub fn set_approval(&self, chat_id: &str, stream_id: &str, approval: Option<PendingApprovalSummary>) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let run_id = if runs.contains_key(stream_id) {
            Some(stream_id.to_owned())
        } else {
            self.by_chat.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned()
        };
        let Some(run_id) = run_id else { return };
        if let Some(run) = runs.get_mut(&run_id)
            && !run.state.is_terminal()
        {
            run.approval = approval;
            run.state = if run.approval.is_some() { StreamState::WaitingForApproval } else { StreamState::Streaming };
        }
        drop(runs);
        self.notify(&run_id);
    }

    pub fn set_terminal(&self, chat_id: &str, stream_id: &str, state: StreamState) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let run_id = if runs.contains_key(stream_id) {
            Some(stream_id.to_owned())
        } else {
            self.by_chat.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned()
        };
        let Some(run_id) = run_id else { return };
        // A run ends once: a later report (a stop asked after it finished) never rewrites how it ended.
        let changed = match runs.get_mut(&run_id) {
            Some(run) if !run.state.is_terminal() => {
                run.approval = None;
                run.question = false;
                run.state = state;
                true
            }
            _ => false,
        };
        drop(runs);
        if changed {
            self.notify(&run_id);
        }
    }

    /// The chat a tracked run belongs to (its owner's audience must match).
    fn chat_of(&self, owner: &str, run_id: &str) -> Option<String> {
        let runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        runs.get(run_id).filter(|run| run.owner == owner).map(|run| run.chat_id.clone())
    }

    /// `pendingQuestion(runId)`: a started chat's live run waits for the person to answer its
    /// question. `asking(chat_id, run_id)` says whether that run's question card is up now.
    pub fn sync_questions(&self, asking: impl Fn(&str, &str) -> bool) {
        let mut changed = Vec::new();
        {
            let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            for (run_id, run) in runs.iter_mut() {
                if run.state.is_terminal() {
                    continue;
                }
                let now = asking(&run.chat_id, run_id);
                if now != run.question {
                    run.question = now;
                    changed.push(run_id.clone());
                }
            }
        }
        for run_id in changed {
            self.notify(&run_id);
        }
    }

    pub fn is_tracked_active_chat(&self, chat_id: &str) -> bool {
        let Some(run_id) = self.by_chat.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned() else {
            return false;
        };
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&run_id)
            .is_some_and(|run| !run.state.is_terminal())
    }

    fn notify(&self, run_id: &str) {
        let callbacks: Vec<_> = self
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run_id)
            .map(|list| list.iter().map(|(_, cb)| cb.clone()).collect())
            .unwrap_or_default();
        for cb in callbacks {
            cb(WatchEvent::Change);
        }
    }
}

struct DesktopApprovalPorts {
    stores: Arc<PortableConfigStores>,
}

impl RunApprovalPorts for DesktopApprovalPorts {
    fn get_settings(&self) -> Value {
        self.stores.settings.load().ok().unwrap_or(Value::Null)
    }

    fn get_workspace(&self, id: &str) -> Option<Value> {
        let local = self.stores.local.load().ok()?;
        local
            .get("workspaces")
            .and_then(Value::as_array)?
            .iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(id))
            .cloned()
    }
}

/// `createAidenRemoteNewWorktrees` dependencies for started chats (TS `aiden-remote-service-main.ts`):
/// the same managed-worktree path a phone's New worktree uses — `config.json` workspaces, Git
/// branches, and the first-message coordinator's ensure/record.
struct ChildWorktreeDeps {
    stores: Arc<PortableConfigStores>,
    git: Arc<aiden_git::GitService>,
    user_data: PathBuf,
    ids: Arc<dyn aiden_core::IdSource>,
    clock: Arc<dyn aiden_core::Clock>,
}

impl aiden_worktrees::RemoteNewWorktreeDependencies for ChildWorktreeDeps {
    type Owner = ();

    fn get_workspace(&self, workspace_id: &str) -> Option<aiden_worktrees::RemoteWorktreeWorkspace> {
        let workspace = self.stores.get_workspace(workspace_id).ok().flatten()?;
        aiden_worktrees::RemoteWorktreeWorkspace::from_value(&workspace)
    }

    fn branches(&self, folder_path: &str) -> Result<aiden_git::GitBranches, String> {
        self.git.branches(Path::new(folder_path), None).map_err(|error| error.message)
    }

    fn ensure(
        &self,
        request: &aiden_worktrees::FirstMessageWorktreeRequest,
        seed: &str,
        _owner: &(),
    ) -> Result<aiden_worktrees::FirstMessageWorktreeInfo, aiden_worktrees::RemoteNewWorktreeEnsureError> {
        crate::worktree_send::ensure_remote_first_message_worktree(
            Arc::clone(&self.stores),
            Arc::clone(&self.git),
            self.user_data.clone(),
            Arc::clone(&self.ids),
            Arc::clone(&self.clock),
            request,
            seed,
        )
        .map_err(|failure| (*failure).into())
    }

    fn owner(&self, _device_id: &str) {}

    fn record(&self, key: &str) -> Option<aiden_worktrees::FirstMessageWorktreeRecord> {
        crate::worktree_send::first_message_worktree_record(&self.user_data, Arc::clone(&self.clock), key)
    }

    fn list_workspaces(&self) -> Option<Vec<aiden_worktrees::RemoteWorktreeWorkspace>> {
        let workspaces = self.stores.list_workspaces().ok()?;
        Some(workspaces.iter().filter_map(aiden_worktrees::RemoteWorktreeWorkspace::from_value).collect())
    }
}

struct DesktopChildChatServices {
    chats: Arc<ChatStore>,
    stores: Arc<PortableConfigStores>,
    git: Arc<aiden_git::GitService>,
    worktrees: Arc<aiden_worktrees::RemoteNewWorktrees<ChildWorktreeDeps>>,
    runs: Arc<DesktopChildRuns>,
    clock: Arc<dyn aiden_core::Clock>,
    ui: UiSender,
    created_by_key: Mutex<HashMap<String, CreatedChildChat>>,
    turns_by_key: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl ChatRunCoreServices for DesktopChildChatServices {
    async fn messages_window(&self, chat_id: &str, limit: usize) -> Result<Vec<RunMessageProjection>, RunCoreError> {
        let chat = self
            .chats
            .get(chat_id)
            .map_err(|e| RunCoreError::new(e.to_string()))?
            .ok_or_else(|| RunCoreError::remote("This chat no longer exists."))?;
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let start = messages.len().saturating_sub(limit);
        let mut out = Vec::new();
        for msg in &messages[start..] {
            let Some(obj) = msg.as_object() else { continue };
            let id = obj.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let role = obj.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
            let text = obj.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
            let created_at = obj.get("createdAt").and_then(Value::as_f64).map(|n| n.to_string()).unwrap_or_default();
            out.push(RunMessageProjection { id, role, text, created_at, outcome_status: None });
        }
        Ok(out)
    }

    fn stream_status(&self, owner: &str, run_id: &str) -> Result<StreamStatus, RunCoreError> {
        let runs = self.runs.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let run = runs.get(run_id).filter(|r| r.owner == owner).ok_or_else(|| RunCoreError::new("unknown stream"))?;
        Ok(StreamStatus { chat_id: run.chat_id.clone(), state: run.state })
    }

    fn pending_approval(&self, owner: &str, run_id: &str) -> Option<PendingApprovalSummary> {
        let runs = self.runs.runs.lock().unwrap_or_else(PoisonError::into_inner);
        runs.get(run_id).filter(|r| r.owner == owner)?.approval.clone()
    }

    fn pending_question(&self, owner: &str, run_id: &str) -> bool {
        let runs = self.runs.runs.lock().unwrap_or_else(PoisonError::into_inner);
        runs.get(run_id).filter(|r| r.owner == owner).is_some_and(|r| r.question)
    }

    fn watch_stream(
        &self,
        owner: &str,
        run_id: &str,
        on_event: Arc<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<WatchGuard, RunCoreError> {
        let _ = self.stream_status(owner, run_id)?;
        let id = self.runs.next_watcher.fetch_add(1, Ordering::SeqCst);
        self.runs
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(run_id.to_owned())
            .or_default()
            .push((id, on_event));
        let watchers = self.runs.watchers.clone();
        let run_key = run_id.to_owned();
        Ok(WatchGuard::new(move || {
            if let Some(list) = watchers.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&run_key) {
                list.retain(|(wid, _)| *wid != id);
            }
        }))
    }
}

#[async_trait]
impl ChildChatServices for DesktopChildChatServices {
    async fn create_chat(
        &self,
        audience: &str,
        key: &str,
        workspace_id: &str,
        model_id: Option<&str>,
    ) -> Result<CreatedChildChat, RunCoreError> {
        let cache_key = format!("{audience}\n{key}");
        if let Some(existing) =
            self.created_by_key.lock().unwrap_or_else(PoisonError::into_inner).get(&cache_key).cloned()
        {
            return Ok(existing);
        }
        let started_by = chat_audience_lead(audience).map(|lead| {
            aiden_json::json!({
                "version": 1,
                "kind": "chat",
                "chatId": lead,
                "at": self.clock.now_ms() as f64,
            })
        });
        let created = self
            .chats
            .create(NewChat {
                workspace_id: Some(workspace_id.to_owned()),
                started_by,
                model: model_id.map(str::to_owned),
                ..NewChat::default()
            })
            .map_err(|e| RunCoreError::remote(e.to_string()))?;
        let id = created
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| RunCoreError::new("Created chat had no id."))?
            .to_owned();
        let result = CreatedChildChat { id, revision: 1 };
        self.created_by_key.lock().unwrap_or_else(PoisonError::into_inner).insert(cache_key, result.clone());
        Ok(result)
    }

    /// `chats.moveToNewWorktree(audience, chatId, revision, key, { text }, { key, stackOnWorktree: true,
    /// baseRef?, branchName? })`: the empty started chat moves into a new managed worktree of its
    /// workspace (stacked on the lead's worktree when the lead is in one). The worktree is keyed,
    /// so a replay finds the one already made instead of making a second.
    async fn move_to_new_worktree(
        &self,
        audience: &str,
        chat_id: &str,
        revision: u64,
        key: &str,
        text: &str,
        options: &ChildWorktreeOptions,
    ) -> Result<MovedWorktreeChat, RunCoreError> {
        let chat = self
            .chats
            .get(chat_id)
            .map_err(|e| RunCoreError::remote(e.to_string()))?
            .ok_or_else(|| RunCoreError::remote("This chat no longer exists."))?;
        let workspace = chat
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| RunCoreError::remote("This chat has no workspace to make a worktree from."))?;
        let empty = chat.get("messages").and_then(Value::as_array).is_none_or(Vec::is_empty);
        // An empty chat already in the worktree made for it answers with that worktree.
        if empty && let Some(branch) = self.worktrees.worktree_branch(chat_id, &workspace, Some(key)) {
            return Ok(MovedWorktreeChat { revision, workspace_id: Some(workspace), branch });
        }
        if !empty {
            return Err(RunCoreError::remote("This chat already has messages, so it stays where it is."));
        }
        let options = aiden_worktrees::RemoteNewWorktreeOptions {
            key: Some(options.key.clone()),
            base_ref: options.base_ref.clone(),
            branch_name: options.branch_name.clone(),
            stack_on_worktree: options.stack_on_worktree,
        };
        let worktrees = Arc::clone(&self.worktrees);
        let (device, source, seed, chat) = (audience.to_owned(), workspace, text.to_owned(), chat_id.to_owned());
        // Git and the coordinator block: keep them off the async workers.
        let made = tokio::task::spawn_blocking(move || worktrees.create(&device, &source, &seed, &chat, &options))
            .await
            .map_err(|_| RunCoreError::remote("The worktree could not be made."))?
            .map_err(|error| RunCoreError::remote(error.message))?;
        match self.chats.move_empty_chat_to_workspace(chat_id, &made.workspace_id) {
            Ok(_) => Ok(MovedWorktreeChat {
                revision: revision + 1,
                workspace_id: Some(made.workspace_id),
                branch: made.branch,
            }),
            Err(error) => {
                // The chat stayed out of the worktree made for it: take it away again.
                let (stores, git, id) = (Arc::clone(&self.stores), Arc::clone(&self.git), made.workspace_id);
                drop(tokio::task::spawn_blocking(move || discard_unused_worktree(&stores, &git, &id)).await);
                Err(RunCoreError::remote(error.to_string()))
            }
        }
    }

    async fn rename_chat(&self, chat_id: &str, revision: u64, title: &str) -> Result<u64, RunCoreError> {
        let _ = self.chats.rename(chat_id, title, None).map_err(|e| RunCoreError::remote(e.to_string()))?;
        Ok(revision + 1)
    }

    async fn remove_chat(&self, chat_id: &str, _revision: u64) -> Result<(), RunCoreError> {
        drop(self.chats.remove(chat_id));
        Ok(())
    }

    async fn start_turn(
        &self,
        audience: &str,
        chat_id: &str,
        key: &str,
        text: &str,
    ) -> Result<StartedChildTurn, RunCoreError> {
        let cache_key = format!("{audience}\n{key}");
        if let Some(stream_id) =
            self.turns_by_key.lock().unwrap_or_else(PoisonError::into_inner).get(&cache_key).cloned()
        {
            return Ok(StartedChildTurn { stream_id });
        }
        let (tx, rx) = oneshot::channel();
        self.ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::StartTurn {
            chat_id: chat_id.to_owned(),
            text: text.to_owned(),
            reply: tx,
        })));
        let stream_id =
            rx.await.map_err(|_| RunCoreError::remote("Aiden is closing."))?.map_err(RunCoreError::remote)?;
        self.runs.register(audience, chat_id, &stream_id);
        self.turns_by_key.lock().unwrap_or_else(PoisonError::into_inner).insert(cache_key, stream_id.clone());
        Ok(StartedChildTurn { stream_id })
    }

    async fn cancel_stream(
        &self,
        _audience: &str,
        chat_id: &str,
        run_id: &str,
        _key: &str,
    ) -> Result<(), RunCoreError> {
        let (tx, rx) = oneshot::channel();
        self.ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::CancelTurn {
            chat_id: chat_id.to_owned(),
            run_id: run_id.to_owned(),
            reply: tx,
        })));
        let live = rx.await.map_err(|_| RunCoreError::remote("Aiden is closing."))?.map_err(RunCoreError::remote)?;
        // A live run reports its own end (stopped) when the stop lands; a run that is no longer
        // live can't report one, so it reads as stopped now (an end already recorded stays).
        if !live {
            self.runs.set_terminal(chat_id, run_id, StreamState::Cancelled);
        }
        Ok(())
    }

    async fn submit_input(
        &self,
        audience: &str,
        run_id: &str,
        mode: &str,
        text: &str,
        _key: &str,
    ) -> Result<SubmitInputOutcome, RunCoreError> {
        let Some(chat_id) = self.runs.chat_of(audience, run_id) else {
            return Ok(SubmitInputOutcome::Rejected { reason: Some("run_not_active".to_owned()) });
        };
        let mode = if mode == "queue" { RunInputMode::FollowUp } else { RunInputMode::Steer };
        let (tx, rx) = oneshot::channel();
        self.ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::SubmitInput {
            chat_id,
            run_id: run_id.to_owned(),
            mode,
            text: text.to_owned(),
            reply: tx,
        })));
        rx.await.map_err(|_| RunCoreError::remote("Aiden is closing."))
    }
}

/// A Bot as the lead of chats it starts in the person's workspaces (`bot-lead.ts`).
pub trait BotLeadPort: Send + Sync {
    /// The Bot's name; `None` when it is gone.
    fn name(&self, bot_id: &str) -> Option<String>;
    /// A saved workspace.
    fn workspace(&self, workspace_id: &str) -> Option<BotStartWorkspace>;
    /// Whether the person lets this Bot start chats in this workspace.
    fn may_start_in(&self, bot_id: &str, workspace_id: &str) -> bool;
    /// Tells the Bot that chats it started ended.
    fn tell(
        &self,
        ending: BotChatEndingDelivery,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionNoticeOutcome, String>> + Send>>;
}

type BotLeadSlot = Arc<OnceLock<Arc<dyn BotLeadPort>>>;

/// [`BotStartPlacePorts`] over the app's workspaces and the person's list for each Bot.
struct BotPlaces {
    bots: BotLeadSlot,
    stores: Arc<PortableConfigStores>,
}

impl BotStartPlacePorts for BotPlaces {
    fn get_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<BotStartWorkspace>> + Send + 'a>> {
        let found = self.bots.get().and_then(|bots| bots.workspace(workspace_id));
        Box::pin(async move { found })
    }

    fn workspace_policy<'a>(
        &'a self,
        workspace_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<WorkspaceApprovalPolicy>> + Send + 'a>> {
        let ports = DesktopApprovalPorts { stores: Arc::clone(&self.stores) };
        let policy = current_workspace_approval(&ports, workspace_id, None);
        Box::pin(async move { policy })
    }

    fn allowed<'a>(
        &'a self,
        bot_id: &'a str,
        workspace: &'a BotStartWorkspace,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let allowed = self.bots.get().is_some_and(|bots| bots.may_start_in(bot_id, &workspace.id));
        Box::pin(async move { allowed })
    }
}

/// `botLeadCeiling(effectiveApprovalMode(settings, true))`: a Bot's approval mode now.
fn bot_ceiling(stores: &PortableConfigStores) -> aiden_approvals::run_approval::ApprovalCeiling {
    let settings = stores.settings.load().ok();
    let settings = settings.as_ref().and_then(|document| document.get("settings"));
    bot_lead_ceiling(aiden_approvals::approval_mode::effective_approval_mode(settings, true))
}

/// Long-lived desktop service for child chats (`chat-orchestration.json`, tool runtime, completions).
pub struct DesktopChildChats {
    pub links: Arc<ChatLinkStore>,
    pub child_chats: Arc<ChildChats>,
    pub completions: Arc<ChildChatCompletions>,
    pub runs: Arc<DesktopChildRuns>,
    chats: Arc<ChatStore>,
    rt_handle: Arc<Mutex<Option<tokio::runtime::Handle>>>,
    /// Chat index listener: a deleted chat's links go with it (`deleteChatLinks`).
    deletions: Mutex<Option<aiden_chats::store::Subscription>>,
    ui: UiSender,
    /// Each chat's live run taint (`leadRunTaint`), registered by the run's approval state.
    pub live_taints: Arc<LiveRunTaints>,
    /// The Bots that may lead chats, once they are running.
    bots: BotLeadSlot,
}

/// `leadRunTaint.tainted`: chat id → whether its live run holds outside content now. A run that
/// ended reads as gone (its approval state dropped), and the saved history answers instead.
#[derive(Default)]
pub struct LiveRunTaints {
    runs: Mutex<HashMap<String, Arc<dyn Fn() -> bool + Send + Sync>>>,
}

impl LiveRunTaints {
    /// The run of `chat_id` that just started reads its taint through `tainted`.
    pub fn register(&self, chat_id: &str, tainted: Arc<dyn Fn() -> bool + Send + Sync>) {
        self.runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned(), tainted);
    }

    /// Whether `chat_id`'s run holds outside content: its live run's taint, else its saved history.
    pub fn tainted(&self, chats: &ChatStore, chat_id: &str) -> bool {
        let live = self.runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(chat_id).cloned();
        live.is_some_and(|tainted| tainted()) || chat_holds_outside_content(chats, chat_id)
    }
}

/// Whether a chat's saved messages hold outside content (`RunTaint` over its history).
fn chat_holds_outside_content(chats: &ChatStore, chat_id: &str) -> bool {
    let Ok(Some(chat)) = chats.get(chat_id) else { return false };
    let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    aiden_chat_orchestration::run_approval::RunApproval::new(&messages, Box::new(|| None)).tainted()
}

impl DesktopChildChats {
    /// Startup (TS `main/index.ts`): the links are read before any tool reads them, then started
    /// chats' endings a quit kept from their lead are posted, without waking it. From here on a
    /// deleted chat's links are forgotten with it.
    pub fn attach_runtime(self: &Arc<Self>, handle: tokio::runtime::Handle) {
        *self.rt_handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle.clone());
        let links = Arc::clone(&self.links);
        let completions = Arc::clone(&self.completions);
        if tokio::runtime::Handle::try_current().is_err() {
            handle.block_on(links.restore());
        }
        handle.spawn(async move {
            links.restore().await;
            completions.recover_owed().await;
        });
        let this = Arc::downgrade(self);
        let subscription = self.chats.on_index_changed(move || {
            // Off the chat store's write: the sweep reads the index again.
            let Some(this) = this.upgrade() else { return };
            let handle = this.rt_handle.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(handle) = handle {
                handle.spawn(async move { this.forget_deleted_chats().await });
            }
        });
        *self.deletions.lock().unwrap_or_else(PoisonError::into_inner) = Some(subscription);
    }

    /// Lets go of the runtime [`Self::attach_runtime`] was given, and of the chat store's listener
    /// (`crate::quit`).
    pub fn detach(&self) {
        drop(self.deletions.lock().unwrap_or_else(PoisonError::into_inner).take());
        drop(self.rt_handle.lock().unwrap_or_else(PoisonError::into_inner).take());
    }

    /// `deleteChatLinks(chatId)` for every linked chat that is no longer in the chat store.
    async fn forget_deleted_chats(&self) {
        let mut gone: Vec<String> = Vec::new();
        for link in self.links.all() {
            for id in [&link.child_chat_id, &link.lead_chat_id] {
                // A Bot's lead conversation is not in the chat index; the links of chats it
                // started stay (TS keeps them so each keeps its ceiling).
                if link.lead_bot_id.is_some() && id == &link.lead_chat_id {
                    continue;
                }
                if !gone.contains(id) && matches!(self.chats.get_meta(id), Ok(None)) {
                    gone.push(id.clone());
                }
            }
        }
        for id in gone {
            self.links.delete_chat(&id).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open(
        user_data: &Path,
        stores: Arc<PortableConfigStores>,
        chats: Arc<ChatStore>,
        clock: Arc<dyn aiden_core::Clock>,
        ids: Arc<dyn aiden_core::IdSource>,
        git: Arc<aiden_git::GitService>,
        ui: UiSender,
    ) -> Arc<Self> {
        let links = Arc::new(ChatLinkStore::new(Arc::new(FileChatLinkStorage::new(user_data))));
        let runs = Arc::new(DesktopChildRuns::default());
        let rt_handle: Arc<Mutex<Option<tokio::runtime::Handle>>> = Arc::new(Mutex::new(None));
        let worktrees = Arc::new(aiden_worktrees::create_remote_new_worktrees(ChildWorktreeDeps {
            stores: Arc::clone(&stores),
            git: Arc::clone(&git),
            user_data: user_data.to_path_buf(),
            ids,
            clock: Arc::clone(&clock),
        }));
        let services: Arc<dyn ChildChatServices> = Arc::new(DesktopChildChatServices {
            chats: Arc::clone(&chats),
            stores: Arc::clone(&stores),
            git: Arc::clone(&git),
            worktrees,
            runs: Arc::clone(&runs),
            clock: Arc::clone(&clock),
            ui: ui.clone(),
            created_by_key: Mutex::new(HashMap::new()),
            turns_by_key: Mutex::new(HashMap::new()),
        });

        let bots: BotLeadSlot = Arc::default();
        let completions = {
            let bots_c = Arc::clone(&bots);
            let links_c = Arc::clone(&links);
            let ui_c = ui.clone();
            let chats_c = Arc::clone(&chats);
            let clock_c = Arc::clone(&clock);
            ChildChatCompletions::new(ChildChatCompletionDeps {
                links: links_c,
                // `noticeDelivery.post(post)`: the window's `NoticeDelivery` (queued into a running
                // lead, an idle lead woken at most six times an hour, else recorded).
                post: Arc::new(move |post| {
                    let ui = ui_c.clone();
                    Box::pin(async move {
                        let (tx, rx) = oneshot::channel();
                        ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::DeliverNotice { post, reply: tx })));
                        rx.await.map_err(|_| "Aiden is closing.".to_owned())
                    })
                }),
                to_bot: Some(Arc::new(move |ending| {
                    let bots = bots_c.get().cloned();
                    Box::pin(async move {
                        match bots {
                            Some(bots) => bots.tell(ending).await,
                            None => {
                                Ok(CompletionNoticeOutcome::Dropped { reason: "unavailable".to_owned(), gone: false })
                            }
                        }
                    })
                })),
                last_reply: Arc::new(move |chat_id| {
                    let chats = Arc::clone(&chats_c);
                    Box::pin(async move {
                        let chat = chats.get(&chat_id).ok().flatten()?;
                        let messages = chat.get("messages").and_then(Value::as_array)?;
                        messages
                            .iter()
                            .rev()
                            .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                            .and_then(|m| m.get("content").and_then(Value::as_str))
                            .map(str::to_owned)
                    })
                }),
                scheduler: Arc::new(TokioCompletionTimerScheduler::new()),
                now: Arc::new(move || clock_c.now_ms().max(0) as u64),
                on_error: Some(Arc::new(|error: &str| {
                    eprintln!(
                        "aiden: chat-orchestration: Could not tell a lead chat that a started chat ended. {error}"
                    );
                })),
            })
        };

        let child_chats = {
            let services_c = Arc::clone(&services);
            let links_c = Arc::clone(&links);
            let links_end = Arc::clone(&links);
            let chats_c = Arc::clone(&chats);
            let chats_end = Arc::clone(&chats);
            let stores_c = Arc::clone(&stores);
            let stores_d = Arc::clone(&stores);
            let bots_lead = Arc::clone(&bots);
            let places = Arc::new(BotPlaces { bots: Arc::clone(&bots), stores: Arc::clone(&stores) });
            let completions_c = Arc::clone(&completions);
            let ui_c = ui.clone();
            let clock_c = Arc::clone(&clock);
            let rt_handle_c = Arc::clone(&rt_handle);
            Arc::new(ChildChats::new(ChildChatsDeps {
                services: Arc::new(move || {
                    let s = Arc::clone(&services_c);
                    Box::pin(async move { Ok(s) })
                }),
                links: links_c,
                lead: Arc::new(move |lead_chat_id| {
                    let chats = Arc::clone(&chats_c);
                    let stores = Arc::clone(&stores_c);
                    let bots = Arc::clone(&bots_lead);
                    Box::pin(async move {
                        let meta =
                            chats.get_meta(&lead_chat_id).map_err(|e| ChildChatError::Internal(e.to_string()))?;
                        if let Some(bot_id) = meta.as_ref().and_then(|meta| meta.get("botId")).and_then(Value::as_str) {
                            // A Bot's own home is private, so each start names a workspace.
                            let Some(title) = bots.get().and_then(|bots| bots.name(bot_id)) else {
                                return Err(ChildChatError::refusal("This Bot is gone."));
                            };
                            return Ok(ChildChatLead {
                                workspace_id: None,
                                title,
                                ceiling: bot_ceiling(&stores),
                                bot_id: Some(bot_id.to_owned()),
                            });
                        }
                        let Some((workspace_id, meta)) = meta.and_then(|meta| {
                            let id = meta.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
                            Some((id.to_owned(), meta))
                        }) else {
                            return Err(ChildChatError::Internal(
                                "This chat has no workspace to start chats in.".to_owned(),
                            ));
                        };
                        let title = meta.get("title").and_then(Value::as_str).unwrap_or("New chat").to_owned();
                        let ports = DesktopApprovalPorts { stores };
                        let Some(policy) = current_workspace_approval(&ports, &workspace_id, None) else {
                            return Err(ChildChatError::Internal("This chat's workspace is gone.".to_owned()));
                        };
                        let ceiling = approval_ceiling_of(&policy);
                        Ok(ChildChatLead { workspace_id: Some(workspace_id), title, ceiling, bot_id: None })
                    })
                }),
                place: Some(Arc::new(move |lead, workspace_id| {
                    let places = Arc::clone(&places);
                    Box::pin(async move { bot_start_place(places.as_ref(), &lead, &workspace_id).await })
                })),
                // `answerIn: async () => \`Aiden on ${await dependencies.hostName()}\``.
                answer_in: {
                    let user_data = user_data.to_path_buf();
                    Arc::new(move || {
                        let user_data = user_data.clone();
                        Box::pin(async move {
                            format!("Aiden on {}", crate::remote_access::persisted_display_name(&user_data))
                        })
                    })
                },
                on_run_ended: Some(Arc::new(move |event| {
                    let comp = Arc::clone(&completions_c);
                    let links = Arc::clone(&links_end);
                    let chats = Arc::clone(&chats_end);
                    let handle = tokio::runtime::Handle::try_current()
                        .ok()
                        .or_else(|| rt_handle_c.lock().unwrap_or_else(PoisonError::into_inner).clone());
                    if let Some(handle) = handle {
                        handle.spawn(async move {
                            // The run read outside content: the lead's notice of its ending
                            // quotes it, so the link says so before the notice goes.
                            if chat_holds_outside_content(&chats, &event.chat_id) {
                                links.mark_child_tainted(&event.chat_id).await;
                            }
                            comp.run_ended(event).await;
                        });
                    }
                })),
                discard_worktree: Some(Arc::new(move |workspace_id| {
                    let (stores, git) = (Arc::clone(&stores_d), Arc::clone(&git));
                    Box::pin(async move {
                        drop(
                            tokio::task::spawn_blocking(move || discard_unused_worktree(&stores, &git, &workspace_id))
                                .await,
                        );
                    })
                })),
                on_changed: Some(Arc::new(move |lead_chat_id| {
                    ui_c.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::Changed {
                        lead_chat_id: lead_chat_id.to_owned(),
                    })));
                })),
                now: Arc::new(move || clock_c.now_ms().max(0) as u64),
            }))
        };

        Arc::new(Self {
            links,
            child_chats,
            completions,
            runs,
            chats,
            rt_handle,
            deletions: Mutex::new(None),
            ui,
            live_taints: Arc::new(LiveRunTaints::default()),
            bots,
        })
    }

    pub fn spawn_refresh(&self, lead_chat_id: String, rt: &tokio::runtime::Handle) {
        let child_chats = Arc::clone(&self.child_chats);
        let ui = self.ui.clone();
        rt.spawn(async move {
            let views = child_chats
                .list(&lead_chat_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|v| v.to_started_chat_view())
                .collect();
            ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::ViewsLoaded { lead_chat_id, views })));
        });
    }

    pub fn spawn_stop(&self, lead_chat_id: String, chat_id: String, rt: &tokio::runtime::Handle) {
        let child_chats = Arc::clone(&self.child_chats);
        let ui = self.ui.clone();
        rt.spawn(async move {
            let error = child_chats.stop(&lead_chat_id, &chat_id).await.err().map(|e| e.to_string());
            ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::StopSettled {
                lead_chat_id,
                ids: vec![chat_id],
                error,
            })));
        });
    }

    pub fn spawn_stop_all(&self, lead_chat_id: String, rt: &tokio::runtime::Handle) {
        let child_chats = Arc::clone(&self.child_chats);
        let ui = self.ui.clone();
        rt.spawn(async move {
            let error = child_chats.stop_all(&lead_chat_id, false).await.err().map(|e| e.to_string());
            ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::StopSettled {
                lead_chat_id,
                ids: Vec::new(),
                error,
            })));
        });
    }

    /// The person started a turn: endings of the chats this one started may wake it again
    /// (`leadChatResumed`), and a started chat is theirs from now on.
    pub fn on_person_sent(&self, chat_id: String, now_ms: u64, rt: &tokio::runtime::Handle) {
        self.completions.resume_lead(&chat_id);
        self.on_person_steered(chat_id, now_ms, rt);
    }

    /// `personTookOverStartedChat`: the lead's `send` and Stop leave a started chat the person
    /// wrote in alone.
    pub fn on_person_steered(&self, chat_id: String, now_ms: u64, rt: &tokio::runtime::Handle) {
        let links = Arc::clone(&self.links);
        let ui = self.ui.clone();
        rt.spawn(async move {
            links.restore().await;
            if let Some(link) = links.get(&chat_id) {
                drop(links.update(&chat_id, |d| d.took_over_at = Some(now_ms)).await);
                ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::Changed {
                    lead_chat_id: link.lead_chat_id,
                })));
            }
        });
    }

    /// Lets Bots lead chats. Connected once, before any run.
    pub fn connect_bots(&self, bots: Arc<dyn BotLeadPort>) {
        drop(self.bots.set(bots));
    }

    /// The Bot's own conversations that lead chats it started.
    async fn bot_lead_chats(&self, bot_id: &str) -> Vec<String> {
        self.links.restore().await;
        let mut leads: Vec<String> = Vec::new();
        for link in self.links.all() {
            if link.lead_bot_id.as_deref() == Some(bot_id) && !leads.contains(&link.lead_chat_id) {
                leads.push(link.lead_chat_id);
            }
        }
        leads
    }

    fn changed(&self, lead_chat_id: String) {
        self.ui.send(UiEvent::App(AppEvent::ChildChats(ChildChatEvent::Changed { lead_chat_id })));
    }

    /// The person stopped or paused a Bot: the chats it started stop too (except ones the person
    /// took over), and their endings aren't reported to it (`botStopped`).
    pub fn bot_stopped(self: &Arc<Self>, bot_id: &str) {
        let Some(handle) = self.rt_handle.lock().unwrap_or_else(PoisonError::into_inner).clone() else { return };
        let (this, bot_id) = (Arc::clone(self), bot_id.to_owned());
        handle.spawn(async move {
            if let Err(error) = this.stop_paused_bot_chats(&bot_id).await {
                eprintln!("aiden-desktop: Bot {bot_id}'s started chats could not be stopped: {error}");
            }
        });
    }

    /// [`Self::bot_stopped`], once those chats have stopped.
    pub async fn stop_paused_bot_chats(&self, bot_id: &str) -> Result<(), String> {
        let mut failure = None;
        for lead in self.bot_lead_chats(bot_id).await {
            self.completions.quiet_lead(&lead);
            if let Err(error) = self.child_chats.stop_all(&lead, true).await {
                failure.get_or_insert(error.to_string());
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Every chat this Bot started, newest first, for its settings (`botStartedChats`).
    pub async fn bot_started_chats(&self, bot_id: &str) -> Result<Vec<StartedChatView>, String> {
        let mut views = Vec::new();
        for lead in self.bot_lead_chats(bot_id).await {
            let listed = self.child_chats.list(&lead).await.map_err(|error| error.to_string())?;
            views.extend(listed.iter().map(|view| view.to_started_chat_view()));
        }
        let created: HashMap<String, u64> =
            self.links.all().into_iter().map(|link| (link.child_chat_id, link.created_at)).collect();
        views.sort_by_key(|view| std::cmp::Reverse(created.get(&view.chat_id).copied().unwrap_or(0)));
        Ok(views)
    }

    /// The person's Stop on one chat a Bot started (`stopBotStartedChat`).
    pub async fn stop_bot_started_chat(&self, bot_id: &str, chat_id: &str) -> Result<(), String> {
        self.links.restore().await;
        let link = self
            .links
            .get(chat_id)
            .filter(|link| link.lead_bot_id.as_deref() == Some(bot_id))
            .ok_or("This Bot didn't start that chat.")?;
        self.child_chats.stop(&link.lead_chat_id, chat_id).await.map_err(|error| error.to_string())?;
        self.changed(link.lead_chat_id);
        Ok(())
    }

    /// A deleted Bot's chats stop; the chats and their links stay, so each keeps the approval
    /// ceiling it started with. A stop that fails keeps the delete pending (`stopDeletedBotChats`).
    pub async fn stop_deleted_bot_chats(&self, bot_id: &str) -> Result<(), String> {
        let mut failure = None;
        for lead in self.bot_lead_chats(bot_id).await {
            if let Err(error) = self.child_chats.stop_all(&lead, true).await {
                failure.get_or_insert(error.to_string());
            }
            self.changed(lead);
        }
        failure.map_or(Ok(()), Err)
    }

    /// `leadChatStopped`: the chats it started stop too (except those the person took over), and
    /// their endings stop waking it until the person next sends there.
    pub fn on_lead_stopped(&self, lead_chat_id: String, rt: &tokio::runtime::Handle) {
        let links = Arc::clone(&self.links);
        let completions = Arc::clone(&self.completions);
        let child_chats = Arc::clone(&self.child_chats);
        // Now, not on the runtime: a message sent right after the Stop must win.
        let quieted = !links.children_of(&lead_chat_id).is_empty();
        if quieted {
            completions.quiet_lead(&lead_chat_id);
        }
        rt.spawn(async move {
            if !quieted {
                links.restore().await;
                if links.children_of(&lead_chat_id).is_empty() {
                    return;
                }
                completions.quiet_lead(&lead_chat_id);
            }
            drop(child_chats.stop_all(&lead_chat_id, false).await);
        });
    }
}

/// Applies a background child-chat event; returns `false` when it changed no visible window state.
pub fn apply_event(app: &mut App, event: ChildChatEvent) -> bool {
    match event {
        ChildChatEvent::StartTurn { chat_id, text, reply } => {
            app.reload_chats();
            let res = app.start_turn_from_lead_chat(&chat_id, &text);
            drop(reply.send(res));
            true
        }
        ChildChatEvent::CancelTurn { chat_id, run_id, reply } => {
            // Only the run the lead started stops: a newer turn (the person's own) is left alone.
            let live = app.turns.live.get(&chat_id).and_then(|live| live.stream_id.as_deref()) == Some(run_id.as_str());
            if live {
                app.cancel_chat_turn(&chat_id);
            }
            drop(reply.send(Ok(live)));
            live
        }
        ChildChatEvent::SubmitInput { chat_id, run_id, mode, text, reply } => {
            let live = app.turns.live.get(&chat_id).and_then(|live| live.stream_id.as_deref()) == Some(run_id.as_str());
            let outcome = if live {
                match app.run_input_from(&chat_id, &text, mode, true) {
                    Ok(result) if result.admitted => SubmitInputOutcome::Admitted,
                    Ok(result) => SubmitInputOutcome::Rejected { reason: result.reason.map(rejection_reason) },
                    Err(_) => SubmitInputOutcome::Rejected { reason: Some("unknown".to_owned()) },
                }
            } else {
                SubmitInputOutcome::Rejected { reason: Some("run_not_active".to_owned()) }
            };
            drop(reply.send(outcome));
            true
        }
        ChildChatEvent::DeliverNotice { post, reply } => {
            // NOTE Gate-rest: `noticeDelivery.post(post)` — the real `NoticeDelivery`.
            crate::notice_delivery::post(app, post, move |outcome| drop(reply.send(outcome.into())));
            true
        }
        ChildChatEvent::Changed { lead_chat_id } => {
            app.reload_chats();
            crate::bots::ui::started_chats_changed(app);
            if app.open_chat_id() == Some(lead_chat_id.as_str())
                && let Some(bg) = app.services.background.as_ref()
            {
                app.services.child_chats.spawn_refresh(lead_chat_id, bg.runtime.handle());
            }
            true
        }
        ChildChatEvent::ViewsLoaded { lead_chat_id, views } => {
            if app.open_chat_id() == Some(lead_chat_id.as_str()) {
                let changed = app.child_chats.lead_chat_id.as_deref() != Some(lead_chat_id.as_str())
                    || app.child_chats.views != views;
                app.child_chats.lead_chat_id = Some(lead_chat_id);
                app.child_chats.views = views;
                return changed;
            }
            false
        }
        ChildChatEvent::StopSettled { lead_chat_id, ids, error } => {
            if ids.is_empty() {
                app.child_chats.chip.stopping.clear();
            } else {
                for id in ids {
                    app.child_chats.chip.stopping.remove(&id);
                }
            }
            if let Some(err) = error {
                app.toast_error_now(&err, None);
            }
            if app.open_chat_id() == Some(lead_chat_id.as_str())
                && let Some(bg) = app.services.background.as_ref()
            {
                app.services.child_chats.spawn_refresh(lead_chat_id, bg.runtime.handle());
            }
            true
        }
    }
}

/// `ChatRunInputRejectionReason` on the wire.
fn rejection_reason(reason: aiden_chat_orchestration::RunInputRejectionReason) -> String {
    use aiden_chat_orchestration::RunInputRejectionReason as Reason;
    match reason {
        Reason::RunNotActive => "run_not_active",
        Reason::Cancelled => "cancelled",
        Reason::Capacity => "capacity",
        Reason::Invalid => "invalid",
    }
    .to_owned()
}

/// `chatTurnArgsToolRefusal(turnAudience)` for `child_chats` in the lead's turn now starting,
/// from that turn's own start options (`chatTurnAudience(options)`): a turn Aiden started — a
/// woken follow-up, a keep-going round, a turn a lead chat sent, or a scheduled task's run —
/// refuses `start`; the person's own turn does not.
pub fn lead_turn_refusal(
    turn: &aiden_chat_orchestration::unattended_turn::UnattendedTurn,
) -> aiden_chat_orchestration::child_chats::tool::RefusalFn {
    let refusal = chat_turn_args_tool_refusal(turn.audience());
    let name = aiden_shared::child_chats::CHILD_CHATS_TOOL_NAME;
    Arc::new(move |args: &Object| refusal(name, &Value::Object(args.clone())))
}

/// `leadTainted: () => leadRunTaint.tainted()`: the lead's live run holds outside content (read
/// when the call runs), or its saved history does.
pub fn lead_tainted(
    chats: Arc<ChatStore>,
    live: Option<Arc<LiveRunTaints>>,
    chat_id: &str,
) -> Arc<dyn Fn() -> bool + Send + Sync> {
    let chat_id = chat_id.to_owned();
    Arc::new(move || match &live {
        Some(live) => live.tainted(&chats, &chat_id),
        None => chat_holds_outside_content(&chats, &chat_id),
    })
}

/// `startedChatRunTrust(chatLinks.get(chatId))`.
pub fn started_chat_run_trust(
    links: &ChatLinkStore,
    chat_id: &str,
) -> aiden_chat_orchestration::child_chats::service::StartedChatRunTrust {
    aiden_chat_orchestration::child_chats::service::started_chat_run_trust(links.get(chat_id).as_ref())
}

pub fn sync_open_chat(app: &mut App) {
    // `pendingQuestion(runId)`: a started chat's run waits on the person's answer.
    let questions = &app.turns.pending_questions;
    app.services
        .child_chats
        .runs
        .sync_questions(|chat_id, run_id| questions.get(chat_id).is_some_and(|prompt| prompt.stream_id == run_id));
    let open = app.open_chat_id().map(str::to_owned);
    if open != app.child_chats.lead_chat_id {
        app.child_chats.chip.popover_open = false;
        app.child_chats.chip.stopping.clear();
        app.child_chats.views.clear();
        app.child_chats.lead_chat_id = open.clone();
        if let (Some(chat_id), Some(bg)) = (open, app.services.background.as_ref()) {
            app.services.child_chats.spawn_refresh(chat_id, bg.runtime.handle());
        }
    }
}

/// `startedChatApprovalCeiling(chatId, startedBy)` (`links-main.ts`): the ceiling a started
/// chat's turn runs under now — its stored ceiling (or the lost-link one when the link is gone)
/// narrowed by what its lead allows today. `None` for a chat no other chat started.
pub fn started_chat_approval_ceiling(
    links: &ChatLinkStore,
    chats: &ChatStore,
    stores: &Arc<PortableConfigStores>,
    chat_id: &str,
) -> Option<aiden_approvals::run_approval::ApprovalCeiling> {
    let meta = chats.get_meta(chat_id).ok().flatten();
    let started_by = meta
        .as_ref()
        .and_then(|m| m.get("startedBy"))
        .and_then(|s| s.get("chatId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let stored =
        aiden_chat_orchestration::child_chats::links::started_chat_ceiling(links, chat_id, started_by.as_deref())?;
    let lead_chat_id = links.get(chat_id).map(|link| link.lead_chat_id).or(started_by);
    // `leadCeiling`: what the lead's workspace allows now, read on every turn of the chat.
    let now = lead_chat_id.and_then(|lead_id| {
        let lead_meta = chats.get_meta(&lead_id).ok().flatten()?;
        if lead_meta.get("botId").and_then(Value::as_str).is_some() {
            return Some(bot_ceiling(stores));
        }
        let workspace_id = lead_meta.get("workspaceId").and_then(Value::as_str)?;
        current_workspace_approval(&DesktopApprovalPorts { stores: Arc::clone(stores) }, workspace_id, None)
            .map(|policy| approval_ceiling_of(&policy))
    });
    Some(aiden_approvals::run_approval::narrow_approval_ceiling(&stored, now.as_ref()))
}
