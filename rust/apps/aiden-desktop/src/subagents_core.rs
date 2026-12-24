//! Desktop durable subagent core services (`G-subcore`):
//! - Production V1/V2 `SubagentRunStoreDispatcher` (`create_production_subagent_run_store`)
//!   with crash-safe startup reconciliation and chat-deletion roll-forward journal
//!   (`DesktopSubagentDeletionJournal` implementing `aiden_chats::application::ChatDeletionJournal`).
//! - Private per-chat `SubagentTranscriptStore` (`subagent-transcripts/<sha256(chatId)>/`).
//! - Bounded `SubagentRuntimeJournal` (`logs/subagent-runtime.log`) integrated with
//!   Settings -> About diagnostic status, privacy-safe export, deletion, and shutdown flush.
//! - V2 control plane (`SubagentControlMainV2`), app-wide child `SubagentRuntimeRegistry`,
//!   and `SubagentEscalationRegistryV2`.
//! - Durable history: live run snapshots are persisted in order (one serial writer, one write per
//!   lifecycle state rather than per streamed token), saved helper transcripts are written to the
//!   private transcript store, and a chat's persisted runs and transcripts are restored into the
//!   Subagents panel when the chat opens (so history survives a restart, as in TS).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_analytics::subagent_diagnostics::{
    SubagentRuntimeFailureRecord, SubagentRuntimeJournal, create_subagent_diagnostic_id,
};
use aiden_chats::application::{AppResult, ChatDeletionJournal};
use aiden_core::{Clock, EnvSnapshot};
use aiden_subagents::child_runtime::SubagentRuntimeRegistry;
use aiden_subagents::control_v2::SubagentControlMainV2;
use aiden_subagents::escalation_v2::SubagentEscalationRegistryV2;
use aiden_subagents::forked_context::delete_chat_fork_overflows;
use aiden_subagents::run_store_core::SubagentRunStoreError;
use aiden_subagents::run_store_v2::{
    ChatDeleteHook, ProductionSubagentRunStoreOptions, SubagentPrivateRunManifestV2, SubagentRunStoreDispatcher,
    create_production_subagent_run_store,
};
use aiden_subagents::transcript_store::{SubagentTranscriptStore, SubagentTranscriptStoreOptions};
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentRunSnapshotV1, SubagentRunState, SubagentRunStateV2};
use tokio::sync::OnceCell;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::subagents_ui::{DesktopSubagentRuntime, SubagentsEvent};

/// One durable write queued by [`DesktopSubagentCore::on_subagents_event`]; a single worker
/// applies them in arrival order so revisions reach the store monotonically.
enum PersistJob {
    Snapshot {
        snapshot: SubagentRunSnapshot,
        manifest: Option<Box<SubagentPrivateRunManifestV2>>,
        /// Told once the write is on disk (or refused), for [`DesktopSubagentCore::persist_new_run`].
        saved: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    Transcript {
        chat_id: String,
        transcript: aiden_subagents::wire::SubagentTranscriptV1,
    },
    Barrier(std::sync::mpsc::Sender<()>),
}

/// TS `onSnapshot: await subagentPersistence.upsert(snapshot)` (llm-client.ts:2766) for a run's
/// first snapshot, which the projector's `flush` holds every launch for. Later states reach the
/// store through their UI event, in order after this one.
pub(crate) fn new_run_persister(
    runtime: &Arc<DesktopSubagentRuntime>,
    published: impl Fn(SubagentRunSnapshotV1, &DesktopSubagentRuntime) -> SubagentRunSnapshot + Send + Sync + 'static,
) -> aiden_subagents::event_projector::PersistSnapshotFn {
    let runtime = Arc::downgrade(runtime);
    Arc::new(move |snapshot: SubagentRunSnapshotV1| {
        let first = snapshot.revision == 1;
        let saved = runtime.upgrade().filter(|_| first).and_then(|runtime| {
            let writer = Arc::clone(runtime.run_writer()?);
            let manifest = runtime.manifest_for_run(&snapshot.run_id);
            Some(writer.persist_new_run(published(snapshot, &runtime), manifest))
        });
        Box::pin(async move {
            match saved {
                Some(saved) => saved.await,
                None => Ok(()),
            }
        })
    })
}

/// What [`DesktopSubagentCore::restore_chat`] read back for one chat.
#[derive(Debug, Default)]
pub struct RestoredSubagentChat {
    pub runs: Vec<SubagentRunSnapshot>,
    pub transcripts: Vec<aiden_transcript_core::subagent_transcript::SubagentTranscriptV1>,
}

/// Real non-test desktop holder for all durable subagent core services.
pub struct DesktopSubagentCore {
    /// Production V1/V2 run-store dispatcher (honors `AIDEN_SUBAGENT_RUN_STORE_V2_ENABLED` /
    /// `AIDEN_SUBAGENT_V2_ENABLED` rollback flags).
    pub run_store: Option<Arc<SubagentRunStoreDispatcher>>,
    /// Private per-chat helper transcript store (`subagent-transcripts/`).
    pub transcript_store: Arc<SubagentTranscriptStore>,
    /// Bounded subagent runtime failure diagnostic journal (`logs/subagent-runtime.log`).
    pub runtime_diagnostics: Arc<SubagentRuntimeJournal>,
    /// V2 subagent control-plane coordinator.
    pub control: Arc<SubagentControlMainV2>,
    /// App-wide child runtime registry & shutdown boundary.
    pub runtime_registry: Arc<SubagentRuntimeRegistry>,
    /// Active depth-1 escalation registry.
    pub escalations: Arc<SubagentEscalationRegistryV2>,
    user_data: PathBuf,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    /// Run-store initialization (startup recovery) result, shared by the writer and restores.
    init: Arc<OnceCell<Result<(), String>>>,
    persist_tx: UnboundedSender<PersistJob>,
    persist_rx: Mutex<Option<UnboundedReceiver<PersistJob>>>,
    /// Last lifecycle state persisted per run id (throttles token-by-token snapshots).
    persisted_states: Mutex<HashMap<String, String>>,
    /// Chat whose persisted history was last restored into the UI.
    restored_chat: Mutex<Option<String>>,
}

async fn ensure_store_initialized(
    store: &SubagentRunStoreDispatcher,
    init: &OnceCell<Result<(), String>>,
) -> Result<(), String> {
    init.get_or_init(|| async { store.initialize().await.map_err(|e| e.to_string()) }).await.clone()
}

/// Converts the UI transcript (`aiden_json`) into the store's wire transcript (`serde`).
fn wire_transcript(
    transcript: &aiden_transcript_core::subagent_transcript::SubagentTranscriptV1,
) -> Option<aiden_subagents::wire::SubagentTranscriptV1> {
    serde_json::from_str(&aiden_json::to_string(&transcript.to_value())).ok()
}

/// Converts a stored wire transcript back into the UI transcript.
pub(crate) fn ui_transcript(
    transcript: &aiden_subagents::wire::SubagentTranscriptV1,
) -> Option<aiden_transcript_core::subagent_transcript::SubagentTranscriptV1> {
    let text = serde_json::to_string(transcript).ok()?;
    let value = aiden_json::parse(&text).ok()?;
    aiden_transcript_core::subagent_transcript::parse_subagent_transcript(&value)
}

fn snapshot_state_key(snapshot: &SubagentRunSnapshot) -> (String, String) {
    match snapshot {
        SubagentRunSnapshot::V1(s) => (s.run_id.clone(), format!("{:?}", s.state)),
        SubagentRunSnapshot::V2(s) => (s.run_id.clone(), format!("{:?}", s.state)),
    }
}

impl DesktopSubagentCore {
    /// Opens the desktop's durable subagent core services under `user_data`.
    pub fn open(user_data: &Path, env: &EnvSnapshot, clock: Arc<dyn Clock>) -> Self {
        let user_data_abs = if user_data.is_absolute() {
            user_data.to_path_buf()
        } else {
            std::env::current_dir().map(|cwd| cwd.join(user_data)).unwrap_or_else(|_| user_data.to_path_buf())
        };

        let clock_for_ts = Arc::clone(&clock);
        let transcript_store = Arc::new(SubagentTranscriptStore::new(
            &user_data_abs,
            SubagentTranscriptStoreOptions { now: Some(Arc::new(move || clock_for_ts.now_ms())), ..Default::default() },
        ));

        let ts_for_delete = Arc::clone(&transcript_store);
        let delete_transcripts: ChatDeleteHook = Arc::new(move |chat_id: String| {
            let store = Arc::clone(&ts_for_delete);
            Box::pin(async move { store.delete_chat(&chat_id).await.map_err(SubagentRunStoreError) })
        });

        let overflow_root = user_data_abs.clone();
        let delete_overflows: ChatDeleteHook = Arc::new(move |chat_id: String| {
            let root = overflow_root.clone();
            Box::pin(async move { delete_chat_fork_overflows(&root, &chat_id).map_err(SubagentRunStoreError) })
        });

        let env_map: HashMap<String, String> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let clock_for_store = Arc::clone(&clock);
        let run_store = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
            environment: env_map,
            user_data_directory: user_data_abs.clone(),
            storage_factory: None,
            now: Some(Arc::new(move || clock_for_store.now_ms())),
            delete_chat_transcripts: Some(delete_transcripts),
            delete_chat_fork_overflows: Some(delete_overflows),
        })
        .ok()
        .map(Arc::new);

        let runtime_diagnostics = Arc::new(SubagentRuntimeJournal::open(
            user_data_abs.join("logs").join("subagent-runtime.log"),
            Arc::clone(&clock),
        ));

        let control = Arc::new(SubagentControlMainV2::new(None, None));
        let runtime_registry = Arc::new(SubagentRuntimeRegistry::new(None));
        let escalations = Arc::new(SubagentEscalationRegistryV2::new(None, None));
        let (persist_tx, persist_rx) = unbounded_channel();

        Self {
            run_store,
            transcript_store,
            runtime_diagnostics,
            control,
            runtime_registry,
            escalations,
            user_data: user_data_abs,
            runtime: Mutex::new(None),
            init: Arc::new(OnceCell::new()),
            persist_tx,
            persist_rx: Mutex::new(Some(persist_rx)),
            persisted_states: Mutex::new(HashMap::new()),
            restored_chat: Mutex::new(None),
        }
    }

    /// Attaches the desktop background tokio runtime and runs startup initialization &
    /// crash-left recovery on the production run store.
    pub fn start(&self, handle: tokio::runtime::Handle) {
        if let Ok(mut guard) = self.runtime.lock() {
            *guard = Some(handle.clone());
        }
        let Some(rx) = self.persist_rx.lock().ok().and_then(|mut g| g.take()) else { return };
        let store = self.run_store.as_ref().map(Arc::clone);
        let init = Arc::clone(&self.init);
        let transcripts = Arc::clone(&self.transcript_store);
        let diag = Arc::clone(&self.runtime_diagnostics);
        handle.spawn(Self::persist_worker(store, init, transcripts, diag, rx));
    }

    /// The single durable writer: runs startup initialization and crash-left recovery first,
    /// then applies queued snapshot and transcript writes in order.
    async fn persist_worker(
        store: Option<Arc<SubagentRunStoreDispatcher>>,
        init: Arc<OnceCell<Result<(), String>>>,
        transcripts: Arc<SubagentTranscriptStore>,
        diag: Arc<SubagentRuntimeJournal>,
        mut rx: UnboundedReceiver<PersistJob>,
    ) {
        let store_ready = match store.as_ref() {
            Some(store) => match ensure_store_initialized(store, &init).await {
                Ok(()) => true,
                Err(err) => {
                    diag.write_failure(&SubagentRuntimeFailureRecord {
                        diagnostic_id: create_subagent_diagnostic_id(),
                        run_id: None,
                        generation_id: None,
                        child_id: None,
                        provider_id: "aiden-subagents".to_owned(),
                        model_id: "run-store".to_owned(),
                        failure: format!("Subagent run store startup initialization failed: {err}"),
                        attempts: 1,
                        diagnostics: Vec::new(),
                    });
                    false
                }
            },
            None => false,
        };
        while let Some(job) = rx.recv().await {
            match job {
                PersistJob::Snapshot { snapshot, manifest, saved } => {
                    let mut result = Ok(());
                    if let (true, Some(store)) = (store_ready, store.as_ref())
                        && let Err(err) = store.upsert(snapshot, manifest.map(|m| *m)).await
                    {
                        eprintln!("aiden: subagents: run snapshot was not saved ({err})");
                        result = Err(err.to_string());
                    }
                    if let Some(saved) = saved {
                        let _sent = saved.send(result);
                    }
                }
                PersistJob::Transcript { chat_id, transcript } => {
                    if let Err(err) = transcripts.write(&chat_id, &transcript).await {
                        eprintln!("aiden: subagents: helper transcript was not saved ({err})");
                    }
                }
                PersistJob::Barrier(done) => {
                    if let Some(store) = store.as_ref() {
                        drop(store.flush().await);
                    }
                    let _sent = done.send(());
                }
            }
        }
    }

    /// Waits (up to `timeout`) until every write queued before this call has been applied.
    /// Returns `false` when the writer has not started or did not reach the barrier in time.
    pub fn flush_persistence(&self, timeout: std::time::Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        if self.persist_tx.send(PersistJob::Barrier(tx)).is_err() {
            return false;
        }
        rx.recv_timeout(timeout).is_ok()
    }

    /// The attached desktop background runtime, once `start` ran.
    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runtime.lock().ok().and_then(|g| g.as_ref().cloned())
    }

    /// `subagentRunStore.close()` on quit, after [`Self::flush_persistence`]: the run folders'
    /// descriptors close and the attached runtime is let go. A simulated crash (`graceful` false)
    /// skips the store's own last flush.
    pub fn close(&self, graceful: bool) {
        drop(self.runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
        self.control.detach_host();
        let Some(store) = self.run_store.clone() else { return };
        let closed = crate::quit::off_runtime(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            Some(runtime.block_on(async move {
                if graceful {
                    store.flush().await?;
                }
                store.close().await
            }))
        });
        if let Some(Some(Err(error))) = closed {
            eprintln!("aiden: the subagent runs did not close cleanly: {error}");
        }
    }

    /// Runs an async future on the attached runtime or a short-lived current-thread runtime when
    /// invoked synchronously (e.g. from UI chat deletion or headless tests).
    fn block_on<F, T>(&self, fut: F) -> Result<T, String>
    where
        F: std::future::Future<Output = T> + Send,
        T: Send,
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
        }
        if let Ok(guard) = self.runtime.lock()
            && let Some(handle) = guard.as_ref().cloned()
        {
            return Ok(handle.block_on(fut));
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create subagent runtime: {e}"))?;
        Ok(rt.block_on(fut))
    }

    /// Records `state_key` as the run's last queued state; `true` when it was not already.
    fn note_persisted_state(&self, run_id: String, state_key: String) -> bool {
        self.persisted_states
            .lock()
            .map(|mut states| states.insert(run_id, state_key.clone()).as_deref() != Some(state_key.as_str()))
            .unwrap_or(true)
    }

    /// Queues a new run's first row at once, instead of when the UI thread gets to its event, and
    /// returns the wait for it. The supervisor awaits it before any child launches (TS
    /// `await this.input.projector?.flush()`, subagent-supervisor-core.ts:4790): a child's first
    /// connector change is journaled against this row and is refused without it.
    pub fn persist_new_run(
        &self,
        snapshot: SubagentRunSnapshot,
        manifest: Option<SubagentPrivateRunManifestV2>,
    ) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let (run_id, state_key) = snapshot_state_key(&snapshot);
        // No writer runs before `start`, so there is nothing to wait for.
        let queued =
            self.run_store.is_some() && self.runtime_handle().is_some() && self.note_persisted_state(run_id, state_key);
        let wait = queued.then(|| {
            let (saved, wait) = tokio::sync::oneshot::channel();
            drop(self.persist_tx.send(PersistJob::Snapshot {
                snapshot,
                manifest: manifest.map(Box::new),
                saved: Some(saved),
            }));
            wait
        });
        async move {
            match wait {
                Some(wait) => wait.await.unwrap_or_else(|_| Err("The run store writer stopped.".to_owned())),
                None => Ok(()),
            }
        }
    }

    /// Observes live subagent UI events to persist durable snapshots and record runtime failures
    /// into the subagent diagnostic journal.
    pub fn on_subagents_event(&self, event: &SubagentsEvent) {
        self.on_subagents_event_with_manifest(event, None);
    }

    /// Same as [`Self::on_subagents_event`] with an optional minted V2 private run manifest.
    pub fn on_subagents_event_with_manifest(
        &self,
        event: &SubagentsEvent,
        manifest: Option<SubagentPrivateRunManifestV2>,
    ) {
        if let SubagentsEvent::Snapshot { snapshot, .. } = event {
            let (run_id, generation_id, child_id, provider_id, model_id, is_failure, is_timeout, error_msg) =
                match snapshot {
                    SubagentRunSnapshot::V1(s) => (
                        s.run_id.clone(),
                        s.generation_id.clone(),
                        s.child_id.clone(),
                        s.provider_id.clone().unwrap_or_else(|| "unknown".to_owned()),
                        s.model_id.clone(),
                        s.state == SubagentRunState::Failed,
                        s.state == SubagentRunState::TimedOut,
                        s.error.clone(),
                    ),
                    SubagentRunSnapshot::V2(s) => (
                        s.run_id.clone(),
                        s.generation_id.clone(),
                        s.child_id.clone(),
                        s.provider_id.clone().unwrap_or_else(|| "unknown".to_owned()),
                        s.model_id.clone(),
                        s.state == SubagentRunStateV2::Failed,
                        s.state == SubagentRunStateV2::TimedOut,
                        s.error.clone(),
                    ),
                };
            if is_failure || is_timeout {
                self.runtime_diagnostics.write_failure(&SubagentRuntimeFailureRecord {
                    diagnostic_id: create_subagent_diagnostic_id(),
                    run_id: Some(run_id),
                    generation_id: Some(generation_id),
                    child_id: Some(child_id),
                    provider_id,
                    model_id,
                    failure: error_msg.unwrap_or_else(|| {
                        if is_timeout {
                            "Subagent run timed out.".to_owned()
                        } else {
                            "Subagent run failed.".to_owned()
                        }
                    }),
                    attempts: 1,
                    diagnostics: Vec::new(),
                });
            }

            // Persist once per lifecycle state (registration, each transition, terminal), not
            // once per streamed token: every upsert rewrites the durable database.
            let (run_id, state_key) = snapshot_state_key(snapshot);
            if self.note_persisted_state(run_id, state_key) && self.run_store.is_some() {
                drop(self.persist_tx.send(PersistJob::Snapshot {
                    snapshot: snapshot.clone(),
                    manifest: manifest.map(Box::new),
                    saved: None,
                }));
            }
        }
        if let SubagentsEvent::SavedTranscript { chat_id, transcript } = event
            && let Some(wire) = wire_transcript(transcript)
        {
            drop(self.persist_tx.send(PersistJob::Transcript { chat_id: chat_id.clone(), transcript: wire }));
        }
    }

    /// Reads a chat's persisted runs (newest first) and their saved helper transcripts.
    /// Waits for startup recovery, so runs a crash left active come back settled.
    pub fn restore_chat(&self, chat_id: &str) -> RestoredSubagentChat {
        let Some(store) = self.run_store.as_ref().map(Arc::clone) else { return RestoredSubagentChat::default() };
        let init = Arc::clone(&self.init);
        let transcripts = Arc::clone(&self.transcript_store);
        let chat = chat_id.to_owned();
        self.block_on(async move {
            if let Err(err) = ensure_store_initialized(&store, &init).await {
                eprintln!("aiden: subagents: run history is unavailable ({err})");
                return RestoredSubagentChat::default();
            }
            let runs = match store.list_by_chat(&chat).await {
                Ok(runs) => runs,
                Err(err) => {
                    eprintln!("aiden: subagents: run history could not be read ({err})");
                    Vec::new()
                }
            };
            let mut saved = Vec::new();
            for run in &runs {
                let run_id = match run {
                    SubagentRunSnapshot::V1(s) => s.run_id.as_str(),
                    SubagentRunSnapshot::V2(s) => s.run_id.as_str(),
                };
                if let Ok(Some(t)) = transcripts.read(&chat, run_id).await
                    && let Some(t) = ui_transcript(&t)
                {
                    saved.push(t);
                }
            }
            RestoredSubagentChat { runs, transcripts: saved }
        })
        .unwrap_or_default()
    }

    /// A chat's persisted runs, without their transcripts (`subagentRunStore.listByChat`), e.g.
    /// the refinement evidence of Settings → Subagents. Empty when history is unavailable.
    pub fn runs_for_chat(&self, chat_id: &str) -> Vec<SubagentRunSnapshot> {
        let Some(store) = self.run_store.as_ref().map(Arc::clone) else { return Vec::new() };
        let init = Arc::clone(&self.init);
        let chat = chat_id.to_owned();
        self.block_on(async move {
            if ensure_store_initialized(&store, &init).await.is_err() {
                return Vec::new();
            }
            store.list_by_chat(&chat).await.unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// `subagentRunStore.listByChat` for callers that fail closed (the empty-chat migration): an
    /// unavailable or unreadable run history is an error, never "no runs".
    pub fn try_runs_for_chat(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshot>, String> {
        let Some(store) = self.run_store.as_ref().map(Arc::clone) else {
            return Err("Subagent run history is unavailable.".to_owned());
        };
        let init = Arc::clone(&self.init);
        let chat = chat_id.to_owned();
        self.block_on(async move {
            ensure_store_initialized(&store, &init).await?;
            store.list_by_chat(&chat).await.map_err(|error| error.to_string())
        })?
    }

    /// Returns `true` once per newly opened chat (the caller then restores its history).
    fn claim_restore(&self, chat_id: Option<&str>) -> bool {
        let Ok(mut last) = self.restored_chat.lock() else { return false };
        if last.as_deref() == chat_id {
            return false;
        }
        *last = chat_id.map(str::to_owned);
        chat_id.is_some()
    }

    /// Durably deletes all private subagent runs, transcripts, and fork overflow sidecars for
    /// `chat_id` (installs the chat-deletion tombstone first). Waits for startup recovery: a
    /// deletion may arrive before the background initialization has finished.
    pub fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        if let Some(store) = self.run_store.as_ref().map(Arc::clone) {
            let init = Arc::clone(&self.init);
            let chat = chat_id.to_owned();
            self.block_on(async move {
                ensure_store_initialized(&store, &init).await?;
                store.delete_chat(&chat).await.map_err(|e| e.to_string())
            })??;
        } else {
            self.block_on(self.transcript_store.delete_chat(chat_id))??;
            delete_chat_fork_overflows(&self.user_data, chat_id)?;
        }
        Ok(())
    }

    /// Completes a journaled chat deletion after the owning chat store removal succeeds.
    pub fn complete_chat_deletion(&self, chat_id: &str) -> AppResult<()> {
        if let Some(store) = self.run_store.as_ref().map(Arc::clone) {
            let init = Arc::clone(&self.init);
            let chat = chat_id.to_owned();
            self.block_on(async move {
                ensure_store_initialized(&store, &init).await?;
                store.complete_chat_deletion(&chat).await.map_err(|e| e.to_string())
            })??;
        }
        Ok(())
    }

    /// Returns any pending chat-deletion tombstones requiring roll-forward reconciliation.
    pub fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        let Some(store) = self.run_store.as_ref().map(Arc::clone) else { return Ok(Vec::new()) };
        let init = Arc::clone(&self.init);
        self.block_on(async move {
            ensure_store_initialized(&store, &init).await?;
            store.pending_chat_deletions().await.map_err(|e| e.to_string())
        })?
    }
}

impl crate::app::App {
    /// Restores the open chat's persisted subagent runs and saved helper transcripts into the
    /// Subagents panel, helper chat and transcript cards when the chat opens. Live snapshots win
    /// (the UI keeps the higher revision), so a restore never rolls a running helper back.
    pub fn restore_persisted_subagent_runs(&mut self) {
        let chat_id = self.open_chat_id().map(str::to_owned);
        if !self.subagents_enabled() || !self.services.subagents_core.claim_restore(chat_id.as_deref()) {
            return;
        }
        let Some(chat_id) = chat_id else { return };
        let restored = self.services.subagents_core.restore_chat(&chat_id);
        if restored.runs.is_empty() {
            return;
        }
        for snapshot in restored.runs {
            self.subagents_ui.upsert_snapshot(&chat_id, snapshot);
        }
        for transcript in restored.transcripts {
            self.subagents_ui.helper_store.remember_saved(&chat_id, transcript);
        }
        self.sync_subagents_transcript_snapshot();
        self.sync_subagents_pill_for_open_chat();
    }
}

/// Real [`ChatDeletionJournal`] implementation backed by [`DesktopSubagentCore`], replacing
/// the pre-v0.4 `NoSubagentRuns` stub.
#[derive(Clone)]
pub struct DesktopSubagentDeletionJournal {
    core: Arc<DesktopSubagentCore>,
}

impl DesktopSubagentDeletionJournal {
    pub fn new(core: Arc<DesktopSubagentCore>) -> Self {
        Self { core }
    }
}

impl ChatDeletionJournal for DesktopSubagentDeletionJournal {
    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        self.core.delete_chat(chat_id)
    }

    fn complete_chat_deletion(&self, chat_id: &str) -> AppResult<()> {
        self.core.complete_chat_deletion(chat_id)
    }

    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        self.core.pending_chat_deletions()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::FakeClock;
    use aiden_subagents::wire::{
        SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentTranscriptEntry,
    };
    use aiden_transcript_core::subagent_transcript as ui;

    fn snapshot(run_id: &str, revision: u64, state: SubagentRunStateV2, text: Option<&str>) -> SubagentRunSnapshot {
        let terminal = state.is_terminal();
        // A live helper snapshot. `authority_revision: 0` matches the dispatcher's default
        // manifest (no V2 authority). `subagents_ui::run_one_child` emits revision 1 with no
        // authority, which the V2 store rejects: live runs persist only once the tool mints a
        // V2-native authority manifest through the supervisor (R-subcore REQUEST G-subui).
        SubagentRunSnapshot::V2(Box::new(SubagentRunSnapshotV2 {
            version: 2,
            run_id: run_id.to_owned(),
            group_id: "group-1".to_owned(),
            generation_id: "gen-chat-1".to_owned(),
            child_id: format!("child-{run_id}"),
            chat_id: "chat-1".to_owned(),
            workspace_id: "default".to_owned(),
            revision,
            role: SubagentRole::Scout,
            label: "Scout".to_owned(),
            task_preview: "Inspect the config.".to_owned(),
            state,
            activity: if terminal { None } else { Some("Working".to_owned()) },
            started_at: 1_000,
            updated_at: 1_000 + revision as i64,
            finished_at: if terminal { Some(1_000 + revision as i64) } else { None },
            model_id: "gpt-5.4-mini".to_owned(),
            provider_id: Some("openai".to_owned()),
            thinking_level: None,
            model_selection: None,
            turns: 1,
            tools: 0,
            tokens: 0,
            usage: None,
            milestones: None,
            projection_notices: None,
            latest_text: text.map(str::to_owned),
            terminal_markdown: if terminal { text.map(str::to_owned) } else { None },
            error: None,
            warnings: Vec::new(),
            parent_run_id: None,
            retry_of_run_id: None,
            depth: 1,
            execution: SubagentExecutionModeV2::Foreground,
            context: SubagentContextModeV2::Fresh,
            authority_revision: 0,
            worktree_summary: None,
            agent_name: None,
            acceptance_status: None,
            watchdog_status: None,
            workflow: None,
            can_resume_workflow: None,
        }))
    }

    fn state_of(snapshot: &SubagentRunSnapshot) -> (String, u64, String) {
        match snapshot {
            SubagentRunSnapshot::V2(s) => (s.run_id.clone(), s.revision, format!("{:?}", s.state)),
            SubagentRunSnapshot::V1(s) => (s.run_id.clone(), s.revision, format!("{:?}", s.state)),
        }
    }

    fn event(snapshot: SubagentRunSnapshot) -> SubagentsEvent {
        SubagentsEvent::Snapshot { chat_id: "chat-1".to_owned(), snapshot }
    }

    #[test]
    fn desktop_subagent_core_chat_deletion_journal_and_diagnostics_round_trip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(FakeClock::new(1_700_000_000_000));
        let env = EnvSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let core = Arc::new(DesktopSubagentCore::open(tmp.path(), &env, clock));

        let journal = DesktopSubagentDeletionJournal::new(Arc::clone(&core));
        assert!(journal.pending_chat_deletions().unwrap().is_empty());

        // A saved helper transcript for chat-del-1 is purged by the chat deletion journal.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let tr = aiden_subagents::wire::SubagentTranscriptV1 {
            version: 1,
            run_id: "run-del-1".to_owned(),
            revision: 1,
            trimmed: false,
            entries: vec![SubagentTranscriptEntry::Task { text: "Inspect files.".to_owned(), previous_run_id: None }],
        };
        rt.block_on(core.transcript_store.write("chat-del-1", &tr)).unwrap();
        assert!(rt.block_on(core.transcript_store.read("chat-del-1", "run-del-1")).unwrap().is_some());

        journal.delete_chat("chat-del-1").unwrap();
        assert!(rt.block_on(core.transcript_store.read("chat-del-1", "run-del-1")).unwrap().is_none());
        assert_eq!(journal.pending_chat_deletions().unwrap(), vec!["chat-del-1".to_owned()]);
        journal.complete_chat_deletion("chat-del-1").unwrap();
        assert!(journal.pending_chat_deletions().unwrap().is_empty());

        // A runtime failure record reaches the bounded diagnostic journal on flush.
        core.runtime_diagnostics.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: create_subagent_diagnostic_id(),
            run_id: Some("run-diag-1".to_owned()),
            generation_id: Some("gen-diag-1".to_owned()),
            child_id: Some("child-diag-1".to_owned()),
            provider_id: "openai".to_owned(),
            model_id: "gpt-5.4-mini".to_owned(),
            failure: "Helper exited unexpectedly".to_owned(),
            attempts: 1,
            diagnostics: Vec::new(),
        });
        assert!(core.runtime_diagnostics.flush(None));
        assert!(tmp.path().join("logs").join("subagent-runtime.log").exists());
    }

    /// rust-only: the row used to be written only once the UI thread handled its event, so a
    /// child's first connector change could find no run to journal against
    #[test]
    fn a_new_run_is_on_disk_when_its_launch_barrier_returns_and_is_not_written_twice() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env = EnvSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let core = DesktopSubagentCore::open(tmp.path(), &env, Arc::new(FakeClock::new(5_000)));
        core.start(runtime.handle().clone());
        let first = snapshot("run-1", 1, SubagentRunStateV2::Running, None);
        let store = Arc::clone(core.run_store.as_ref().expect("run store"));
        let rows = runtime.block_on(async {
            core.persist_new_run(first.clone(), None).await.expect("saved");
            store.list_by_chat("chat-1").await.expect("rows")
        });
        assert_eq!(rows.iter().map(state_of).collect::<Vec<_>>(), vec![state_of(&first)]);
        // The UI event for the same state is not queued again; the next state still is.
        core.on_subagents_event(&event(first));
        let done = snapshot("run-1", 2, SubagentRunStateV2::Completed, Some("Fine."));
        core.on_subagents_event(&event(done.clone()));
        assert!(core.flush_persistence(std::time::Duration::from_secs(10)));
        let rows = runtime.block_on(store.list_by_chat("chat-1")).expect("rows");
        assert_eq!(rows.iter().map(state_of).collect::<Vec<_>>(), vec![state_of(&done)]);
    }

    #[test]
    fn live_runs_and_helper_transcripts_persist_and_restore_after_restart() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env = EnvSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        {
            let core = DesktopSubagentCore::open(tmp.path(), &env, Arc::new(FakeClock::new(5_000)));
            core.start(runtime.handle().clone());
            // run-1 streams two running revisions then completes; run-2 is still running when
            // the app goes away.
            core.on_subagents_event(&event(snapshot("run-1", 1, SubagentRunStateV2::Running, None)));
            core.on_subagents_event(&event(snapshot("run-1", 2, SubagentRunStateV2::Running, Some("Look"))));
            core.on_subagents_event(&event(snapshot("run-1", 3, SubagentRunStateV2::Completed, Some("Looks fine."))));
            core.on_subagents_event(&event(snapshot("run-2", 1, SubagentRunStateV2::Running, None)));
            core.on_subagents_event(&SubagentsEvent::SavedTranscript {
                chat_id: "chat-1".to_owned(),
                transcript: ui::SubagentTranscriptV1 {
                    version: 1,
                    run_id: "run-1".to_owned(),
                    revision: 3,
                    trimmed: false,
                    entries: vec![
                        ui::SubagentTranscriptEntry::Task {
                            text: "Inspect the config.".to_owned(),
                            previous_run_id: None,
                        },
                        ui::SubagentTranscriptEntry::Message {
                            text: "Looks fine.".to_owned(),
                            steps: Vec::new(),
                            started_at: 1_000.0,
                            finished_at: Some(1_003.0),
                        },
                    ],
                },
            });
            assert!(core.flush_persistence(std::time::Duration::from_secs(10)));
        }

        // Restart: a fresh core over the same profile restores the chat's history.
        let core = DesktopSubagentCore::open(tmp.path(), &env, Arc::new(FakeClock::new(9_000)));
        core.start(runtime.handle().clone());
        let restored = core.restore_chat("chat-1");
        let mut runs: Vec<_> = restored.runs.iter().map(state_of).collect();
        runs.sort();
        assert_eq!(
            runs,
            vec![
                ("run-1".to_owned(), 3, "Completed".to_owned()),
                // Startup recovery settles the run a crash left active.
                ("run-2".to_owned(), 2, "Interrupted".to_owned()),
            ]
        );
        assert_eq!(restored.transcripts.len(), 1);
        assert_eq!(restored.transcripts[0].run_id, "run-1");
        assert_eq!(restored.transcripts[0].entries.len(), 2);
        assert_eq!(restored.transcripts[0].entries[1].text(), "Looks fine.");
        assert!(core.restore_chat("chat-other").runs.is_empty());

        // Restores happen once per newly opened chat.
        assert!(core.claim_restore(Some("chat-1")));
        assert!(!core.claim_restore(Some("chat-1")));
        assert!(core.claim_restore(Some("chat-2")));
        assert!(!core.claim_restore(None));
    }
}
