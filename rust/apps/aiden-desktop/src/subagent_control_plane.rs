//! Desktop `subagents:manage` (TS `main/handlers/subagents.ts`) and the foreground control
//! bindings TS `subagentControlMainV2.register(...)` / `update(...)` keep for every live
//! foreground helper.
//!
//! - Every published V2 foreground snapshot reaches [`forward_snapshot`]; a per-runtime task
//!   registers the run with [`SubagentControlMainV2`] on first sight (owner Stop, live Steer,
//!   current-snapshot and publish hooks) and advances the binding on each later revision, in
//!   publish order.
//! - The panel, composer-pill tray and helper chat call [`manage`], which goes through
//!   [`manage_subagent_for_document_v2`] (chat + workspace resolved in main, document ownership
//!   checked) into [`SubagentControlMainV2::execute_parsed_for_document`], exactly as React's
//!   `subagentsApi.manage(chatId, request)` reaches `subagentControlMainV2.executeForDocument`.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_chats::ChatStore;
use aiden_subagents::authority_v2::SUBAGENT_AUTHORITY_VERSION;
use aiden_subagents::control_ipc::{
    ControlChatRecord, RendererDocumentOwner, SubagentControlDocumentScopeV2, SubagentControlIpcDependenciesV2,
    SubagentManagementResultV2, manage_subagent_for_document_v2,
};
use aiden_subagents::control_v2::{
    SubagentControlDocumentScope, SubagentControlHooks, SubagentControlMainV2, SubagentControlRegistration,
    SubagentControlResultV2, SubagentDetachHandlerV2,
};
use aiden_subagents::management_v2::{SubagentManagementRequestV2, parse_subagent_management_result_v2};
use aiden_subagents::wire::{SubagentExecutionModeV2, SubagentRunSnapshotV2};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{DesktopSubagentRuntime, SubagentRunSnapshot, snapshot_fields, supervisor_bridge};

/// TS `subagents:manage` failure text the renderer receives for every rejected request.
pub(crate) const MANAGE_FAILED: &str = "Aiden could not manage this subagent.";
/// TS `subagentsApi.manage`: a result that does not parse or answers another action.
pub(crate) const INVALID_RESPONSE: &str = "Aiden returned an invalid subagent control response.";

/// The renderer document that owns a chat's foreground runs. The desktop draws every chat in
/// its one main window, so each chat's controls belong to that chat's document (the same id the
/// foreground retry preparation binds).
pub(crate) fn owner_document_id(chat_id: &str) -> String {
    format!("chat-{chat_id}")
}

/// One runtime's control plane: the V2 coordinator and the ordered binding queue.
struct Binder {
    control: Arc<SubagentControlMainV2>,
    tx: mpsc::UnboundedSender<SubagentRunSnapshotV2>,
}

type BinderRegistry = Mutex<Vec<(usize, Weak<DesktopSubagentRuntime>, Arc<Binder>)>>;

fn binders() -> &'static BinderRegistry {
    static BINDERS: OnceLock<BinderRegistry> = OnceLock::new();
    BINDERS.get_or_init(|| Mutex::new(Vec::new()))
}

fn binder_for(runtime: &DesktopSubagentRuntime) -> Option<Arc<Binder>> {
    let key = std::ptr::from_ref(runtime) as usize;
    binders()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(k, weak, _)| *k == key && weak.strong_count() > 0)
        .map(|(_, _, b)| Arc::clone(b))
}

/// The V2 control coordinator bound to `runtime`, once [`install`] ran.
pub(crate) fn control_for(runtime: &DesktopSubagentRuntime) -> Option<Arc<SubagentControlMainV2>> {
    binder_for(runtime).map(|b| Arc::clone(&b.control))
}

/// Binds `runtime`'s foreground helpers onto `control` (TS llm-client passes
/// `subagentControlMainV2` into every foreground persistence).
pub(crate) fn install(
    runtime: &Arc<DesktopSubagentRuntime>,
    control: Arc<SubagentControlMainV2>,
    handle: &tokio::runtime::Handle,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<SubagentRunSnapshotV2>();
    let key = Arc::as_ptr(runtime) as usize;
    {
        let mut list = binders().lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|(k, weak, _)| weak.strong_count() > 0 && *k != key);
        list.push((key, Arc::downgrade(runtime), Arc::new(Binder { control: Arc::clone(&control), tx })));
    }
    let weak = Arc::downgrade(runtime);
    handle.spawn(async move {
        let mut detach_scopes: HashSet<(String, String)> = HashSet::new();
        while let Some(snapshot) = rx.recv().await {
            if control.has_binding(&snapshot.run_id).await {
                // TS `subagentControlMainV2.update(runId, snapshot)`: a stale or post-stop
                // revision is refused by the registry and stays a UI-only publish.
                drop(control.update(&snapshot.run_id.clone(), snapshot).await);
                continue;
            }
            let Some(runtime) = weak.upgrade() else { break };
            let scope = (snapshot.chat_id.clone(), snapshot.workspace_id.clone());
            if detach_scopes.insert(scope.clone()) {
                control.register_detach_handler(&scope.0, &scope.1, detach_handler(&runtime, &scope.0, &scope.1));
            }
            let registration = SubagentControlRegistration {
                owner_document_id: owner_document_id(&snapshot.chat_id),
                hooks: control_hooks(&runtime, &snapshot.chat_id, &snapshot.run_id),
                snapshot,
            };
            drop(control.register(registration).await);
        }
    });
}

/// `emit_snapshot`: queues a published foreground V2 snapshot for its control binding.
pub(crate) fn forward_snapshot(runtime: &DesktopSubagentRuntime, snapshot: &SubagentRunSnapshot) {
    let SubagentRunSnapshot::V2(v2) = snapshot else { return };
    if v2.execution != SubagentExecutionModeV2::Foreground {
        return;
    }
    if let Some(binder) = binder_for(runtime) {
        drop(binder.tx.send((**v2).clone()));
    }
}

/// TS `subagentPersistence` registration hooks for one foreground run.
fn control_hooks(runtime: &Arc<DesktopSubagentRuntime>, chat_id: &str, run_id: &str) -> SubagentControlHooks {
    let stop_rt = Arc::downgrade(runtime);
    let steer_rt = Arc::downgrade(runtime);
    let current_rt = Arc::downgrade(runtime);
    let publish_rt = Arc::downgrade(runtime);
    let (stop_run, steer_run, steer_chat, current_run, current_chat, publish_chat) = (
        run_id.to_owned(),
        run_id.to_owned(),
        chat_id.to_owned(),
        run_id.to_owned(),
        chat_id.to_owned(),
        chat_id.to_owned(),
    );
    SubagentControlHooks {
        // TS `stop`: aborts the child with the owner-stop reason; the registry fences the run
        // `stopped` and publishes that snapshot through `on_snapshot`.
        stop: Arc::new(move || {
            let Some(runtime) = stop_rt.upgrade() else { return Ok(()) };
            let flag = runtime.cancels.lock().unwrap_or_else(PoisonError::into_inner).get(&stop_run).cloned();
            if let Some(cancel) = flag {
                cancel.store(true, Ordering::SeqCst);
            } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let run_id = stop_run.clone();
                handle.spawn(async move {
                    supervisor_bridge::stop_supervised_run(&run_id).await;
                });
            }
            Ok(())
        }),
        // TS `steer`: the live child takes the guidance through its supervisor's steer slot.
        steer: Some(Arc::new(move |instruction: String| {
            let runtime = steer_rt.upgrade();
            let (chat_id, run_id) = (steer_chat.clone(), steer_run.clone());
            Box::pin(async move {
                let runtime = runtime.ok_or_else(|| "The desktop subagent runtime is unavailable.".to_owned())?;
                if supervisor_bridge::steer_foreground_run(&runtime, &chat_id, &run_id, &instruction) {
                    Ok(())
                } else {
                    Err("Subagent steering is unavailable for this run.".to_owned())
                }
            })
        })),
        current_snapshot: Some(Arc::new(move || {
            let runtime = current_rt.upgrade()?;
            runtime.snapshots_for_chat(&current_chat).into_iter().find_map(|s| match s {
                SubagentRunSnapshot::V2(v2) if v2.run_id == current_run => Some(*v2),
                _ => None,
            })
        })),
        on_snapshot: Some(Arc::new(move |snapshot: SubagentRunSnapshotV2| {
            if let Some(runtime) = publish_rt.upgrade() {
                runtime.emit_snapshot(&publish_chat, SubagentRunSnapshot::V2(Box::new(snapshot)));
            }
        })),
        ..SubagentControlHooks::default()
    }
}

/// TS llm-client `registerDetachHandler(scope, detach)`: the chat's foreground helpers move into
/// the background runtime through the background host.
fn detach_handler(runtime: &Arc<DesktopSubagentRuntime>, chat_id: &str, workspace_id: &str) -> SubagentDetachHandlerV2 {
    let weak = Arc::downgrade(runtime);
    let (chat_id, workspace_id) = (chat_id.to_owned(), workspace_id.to_owned());
    Arc::new(move |run_id: String| {
        let runtime = weak.upgrade();
        let (chat_id, workspace_id) = (chat_id.clone(), workspace_id.clone());
        Box::pin(async move {
            let runtime = runtime.ok_or_else(|| "The desktop subagent runtime is unavailable.".to_owned())?;
            let host = supervisor_bridge::background_host::host_for(&runtime);
            host.control_detach(&chat_id, &workspace_id, &run_id).await
        })
    })
}

/// The desktop's renderer document: never destroyed while the app runs.
struct DesktopDocument(String);

impl RendererDocumentOwner for DesktopDocument {
    fn document_id(&self) -> &str {
        &self.0
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

/// TS handler deps: `getChat` from the chat store, `execute` through `executeForDocument`.
struct ManageDeps {
    chats: Arc<ChatStore>,
    control: Arc<SubagentControlMainV2>,
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

impl SubagentControlIpcDependenciesV2 for ManageDeps {
    fn get_chat(&self, chat_id: String) -> BoxFut<Result<Option<ControlChatRecord>, String>> {
        let meta = self.chats.get_meta(&chat_id).map_err(|e| e.to_string());
        Box::pin(async move {
            Ok(meta?.map(|meta| ControlChatRecord {
                id: meta.get("id").and_then(aiden_json::Value::as_str).unwrap_or(&chat_id).to_owned(),
                workspace_id: meta.get("workspaceId").and_then(aiden_json::Value::as_str).map(str::to_owned),
            }))
        })
    }

    fn execute(
        &self,
        scope: SubagentControlDocumentScopeV2,
        request: SubagentManagementRequestV2,
    ) -> BoxFut<Result<SubagentManagementResultV2, String>> {
        let control = Arc::clone(&self.control);
        Box::pin(async move {
            let scope = SubagentControlDocumentScope {
                chat_id: scope.chat_id,
                workspace_id: scope.workspace_id,
                owner_document_id: scope.owner_document_id,
            };
            // TS retry answers `{ sourceSnapshot, snapshot }`: the source is the run as the
            // control plane holds it right before the retry.
            let source = match &request {
                SubagentManagementRequestV2::Retry { run_id, .. } => {
                    let status = SubagentManagementRequestV2::Status {
                        version: SUBAGENT_AUTHORITY_VERSION,
                        run_id: run_id.clone(),
                    };
                    match control.execute_parsed_for_document(&scope, &status).await? {
                        SubagentControlResultV2::Status { snapshot } => Some(*snapshot),
                        _ => None,
                    }
                }
                _ => None,
            };
            let result = control.execute_parsed_for_document(&scope, &request).await?;
            Ok(SubagentManagementResultV2 {
                ok: true,
                message: None,
                run: Some(result_wire(result, source)?),
                runs: None,
            })
        })
    }
}

/// TS `SubagentManagementResultV2` wire shape of a control result.
fn result_wire(result: SubagentControlResultV2, source: Option<SubagentRunSnapshotV2>) -> Result<Value, String> {
    let snap = |s: &SubagentRunSnapshotV2| serde_json::to_value(s).map_err(|e| e.to_string());
    Ok(match result {
        SubagentControlResultV2::Status { snapshot } => {
            json!({ "version": 2, "action": "status", "snapshot": snap(&snapshot)? })
        }
        SubagentControlResultV2::Wait { settled, snapshot } => {
            json!({ "version": 2, "action": "wait", "snapshot": snap(&snapshot)?, "timedOut": !settled })
        }
        SubagentControlResultV2::Stop { changed, snapshot } => {
            json!({ "version": 2, "action": "stop", "snapshot": snap(&snapshot)?, "changed": changed })
        }
        SubagentControlResultV2::Steer { snapshot, .. } => {
            json!({ "version": 2, "action": "steer", "snapshot": snap(&snapshot)? })
        }
        SubagentControlResultV2::Retry { snapshot } => {
            let source = source.ok_or_else(|| INVALID_RESPONSE.to_owned())?;
            json!({ "version": 2, "action": "retry", "sourceSnapshot": snap(&source)?, "snapshot": snap(&snapshot)? })
        }
        SubagentControlResultV2::Detach { source_snapshot, snapshot } => json!({
            "version": 2,
            "action": "detach",
            "sourceSnapshot": snap(&source_snapshot)?,
            "snapshot": snap(&snapshot)?,
        }),
        SubagentControlResultV2::DiscardWorktree { snapshot, worktree_summary } => json!({
            "version": 2,
            "action": "discard_worktree",
            "snapshot": snap(&snapshot)?,
            "worktreeSummary": serde_json::to_value(&worktree_summary).map_err(|e| e.to_string())?,
        }),
    })
}

/// React `subagentsApi.manage(chatId, request)` → `subagents:manage`: the parsed main result for
/// `request.action`, or the TS failure text.
pub(crate) async fn manage(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    request: Value,
) -> Result<Value, String> {
    let control = control_for(runtime).ok_or_else(|| MANAGE_FAILED.to_owned())?;
    let action = request.get("action").and_then(Value::as_str).unwrap_or_default().to_owned();
    let owner = DesktopDocument(owner_document_id(chat_id));
    let deps = ManageDeps { chats: Arc::clone(&runtime.chats), control };
    // TS logs the cause and answers the renderer with one generic failure.
    let result = manage_subagent_for_document_v2(&owner, &json!(chat_id), &request, &deps)
        .await
        .map_err(|_| MANAGE_FAILED.to_owned())?;
    let wire = result.run.unwrap_or(Value::Null);
    let parsed = parse_subagent_management_result_v2(&wire)
        .filter(|parsed| parsed.get("action").and_then(Value::as_str) == Some(action.as_str()))
        .ok_or_else(|| INVALID_RESPONSE.to_owned())?;
    // React `applyManagedSnapshot`: the run's next snapshot reaches the chat.
    for key in ["sourceSnapshot", "snapshot"] {
        if let Some(snapshot) = parsed.get(key).cloned()
            && let Ok(snapshot) = serde_json::from_value::<SubagentRunSnapshotV2>(snapshot)
            && snapshot.chat_id == chat_id
        {
            runtime.emit_snapshot(chat_id, SubagentRunSnapshot::V2(Box::new(snapshot)));
        }
    }
    Ok(parsed)
}

/// Whether [`manage`] is the way to a run. It also answers for the runs an earlier app left, which
/// only the saved runs still know; a live run of the older kind has no binding there.
pub(crate) fn is_addressable(runtime: &DesktopSubagentRuntime, chat_id: &str, run_id: &str) -> bool {
    control_for(runtime).is_some()
        && !runtime
            .snapshots_for_chat(chat_id)
            .iter()
            .any(|run| matches!(run, SubagentRunSnapshot::V1(_)) && snapshot_fields(run).run_id == run_id)
}
