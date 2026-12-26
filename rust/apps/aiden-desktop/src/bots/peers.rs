//! Desktop Bot peers wiring (`main/services/bot-peers/{actor,runtime,service}.ts`).
//!
//! Composes the real [`BotPeerService`] over the desktop profile: protected capability-store
//! persistence (`getPeerMessagingState`/`savePeerMessagingState`), the real [`BotStore`] directory,
//! the real [`BotSessionService`] runtime receipts/Stop/rows/evidence, the real open-work links, the
//! real routine-model and delivery services, and the shared Bot mutation gate. The same
//! [`DesktopBotPeersService`] implements both the desktop IPC owner port (`bots:peers:*`) and the
//! Remote Access [`RemoteBotPeersHost`] port (`/bots/:id/peers*`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_bot_handlers::bot_peers::{BotPeerEvidenceKind, BotPeerInvocation, BotPeerOwnerPort};
use aiden_bot_runtime::bot_execution::bot_response_digest;
use aiden_bot_runtime::bot_linked_work::{LinkedWorkEvidenceKind, inspect_linked_bot_work};
use aiden_bot_runtime::bot_session_service::{BotSendInput, BotSessionService, BotSessionState};
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::delivery::funnel::BotDeliveryInput;
use aiden_bots::delivery::log::{BotDeliveryClass, BotDeliveryPublication, FnPublication};
use aiden_bots::open_work::service::BotOpenWorkService;
use aiden_bots::open_work::stop::{BotLinkedWorkEvidence, BotLinkedWorkStopOutcome};
use aiden_bots::open_work::store::{PeerReservationInput, PublicationGuard};
use aiden_bots::peers::authority::{BotPeerInputOrigin, BotPeerSourceFacts, inspect_bot_peer_input_origin};
use aiden_bots::peers::service::{
    BotPeerConversationRow, BotPeerEvidence, BotPeerExchangeDetail, BotPeerFinalDelivery, BotPeerHostIdentity,
    BotPeerIdentity, BotPeerLifetime, BotPeerLinksPort, BotPeerMessage, BotPeerMutation, BotPeerMutationResult,
    BotPeerObserveReplyInput, BotPeerPersistencePort, BotPeerPublication, BotPeerPublicationTargets,
    BotPeerRuntimeEvidence, BotPeerRuntimePort, BotPeerRuntimeReceipt, BotPeerService, BotPeerServiceOptions,
    BotPeerStopMutation, BotPeerStopResult, BotPeerWakeScheduler, BotPeerWakeSchedulerOptions, BotPeerWakeTimers,
};
use aiden_bots::routine_models::{BotExecutionClaim, BotRoutineModelService};
use aiden_core::Clock;
use aiden_json::Value;
use aiden_pi_ai::types::{AssistantMessage, Content};
use aiden_remote_host::HostError;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::bots::{RemoteBotPeersHost, RemoteBotRequestLifetime};
use async_trait::async_trait;
use serde::Serialize;

use super::panel::BotPanelPart;
use super::runtime::DesktopBotRuntime;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The long-lived runtime peer session and scheduler work runs on. Keeping one runtime for the
/// process life means a durable session driver opened by peer admission keeps running after the
/// admitting thread returns.
pub(crate) fn peer_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("aiden-bot-peers")
            .enable_all()
            .build()
            .unwrap_or_else(|error| panic!("aiden bot peers runtime could not start: {error}"))
    })
}

/// The process-long runtime, for services that keep timers and session work running.
pub(crate) fn runtime_handle() -> tokio::runtime::Handle {
    peer_runtime().handle().clone()
}

/// Run a session future from a synchronous peer port, off the caller's async context.
pub(crate) fn run_sync<T: Send>(work: impl Future<Output = T> + Send) -> T {
    let runtime = peer_runtime();
    std::thread::scope(|scope| match scope.spawn(move || runtime.block_on(work)).join() {
        Ok(value) => value,
        Err(payload) => std::panic::resume_unwind(payload),
    })
}

fn wire<T: Serialize>(value: &T) -> Result<Value, String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    aiden_json::parse(&text).map_err(|e| e.to_string())
}

fn host_message(error: String) -> HostError {
    HostError::msg(error)
}

// ── Persistence ───────────────────────────────────────────────────────────────────────────────

struct DesktopPeerPersistence {
    store: Arc<BotCapabilityStore>,
}

impl BotPeerPersistencePort for DesktopPeerPersistence {
    fn read(&self) -> Result<Option<String>, String> {
        self.store.get_peer_messaging_state().map_err(|e| e.to_string())
    }

    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.store
            .save_peer_messaging_state(previous, next, &|| assert_current().map_err(CapabilityError::Message), &|| {
                is_current()
            })
            .map_err(|e| e.to_string())
    }
}

// ── Runtime port over the real durable Bot session service ────────────────────────────────────

struct DesktopPeerRuntime {
    sessions: BotSessionService,
}

fn session_state_kind(state: &BotSessionState) -> &'static str {
    match state {
        BotSessionState::Idle => "idle",
        BotSessionState::Running { .. } => "running",
        BotSessionState::Paused { .. } => "paused",
        BotSessionState::Interrupted { .. } => "interrupted",
        BotSessionState::NeedsModel | BotSessionState::ModelError { .. } => "unavailable",
    }
}

impl BotPeerRuntimePort for DesktopPeerRuntime {
    fn state(&self, bot_id: &str) -> Result<String, String> {
        match run_sync(self.sessions.routine_state(bot_id)) {
            Ok(state) => Ok(session_state_kind(&state).to_owned()),
            Err(_) => Ok("unavailable".to_owned()),
        }
    }

    fn admit(
        &self,
        bot_id: &str,
        text: &str,
        request_id: &str,
        peer_origin: BotPeerInputOrigin,
    ) -> Result<String, String> {
        let proof = inspect_bot_peer_input_origin(&peer_origin)?;
        if proof.bot_id != bot_id {
            return Err("This peer input belongs to another Bot.".to_owned());
        }
        (proof.assert_current)()?;
        let mut input = BotSendInput::new(text);
        input.request_id = Some(request_id.to_owned());
        input.when_busy = Some("followUp".to_owned());
        input.if_not_interrupted = true;
        input.peer_origin = Some(peer_origin);
        let result = run_sync(self.sessions.send(bot_id, input))?;
        if result.submission_id.is_empty() {
            return Err("The peer input has no durable receipt.".to_owned());
        }
        Ok(result.submission_id)
    }

    fn receipt(
        &self,
        bot_id: &str,
        request_id: &str,
        publication: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeReceipt>, String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let conversation = run_sync(self.sessions.conversation(bot_id))?;
        let record = conversation.submission_by_request(request_id).map_err(|e| e.to_string())?;
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let Some(record) = record.filter(|record| record.sub_type == "input") else {
            return Ok(None);
        };
        let base = BotPeerRuntimeReceipt {
            submission_id: record.id.to_string(),
            entry_id: record.entry.map(|id| id.to_string()),
            state: String::new(),
            text: None,
            result_entry_id: None,
            response_digest: None,
            truncated: None,
        };
        let state = match record.status.as_str() {
            "queued" => BotPeerRuntimeReceipt { state: "queued".to_owned(), ..base },
            "unanswered" => BotPeerRuntimeReceipt {
                state: if record.reason.as_deref() == Some("aborted") { "cancelled" } else { "failed" }.to_owned(),
                ..base
            },
            "done" => {
                let answer = record.answer;
                let response_digest = answer
                    .and_then(|id| conversation.entry_by_id(id).ok().flatten())
                    .and_then(|entry| entry.model.into_iter().next())
                    .and_then(|message| serde_json::from_value::<AssistantMessage>(message).ok())
                    .map(|message| bot_response_digest(&message));
                BotPeerRuntimeReceipt {
                    state: "completed".to_owned(),
                    result_entry_id: answer.map(|id| id.to_string()),
                    response_digest,
                    ..base
                }
            }
            _ => {
                let source = record.id.to_string();
                let state = match inspect_linked_bot_work(&conversation, &source).map_err(|e| e.to_string())? {
                    aiden_bots::open_work::stop::BotLinkedWorkInspection::Running { .. } => "running",
                    aiden_bots::open_work::stop::BotLinkedWorkInspection::Queued => "queued",
                    _ => "interrupted",
                };
                BotPeerRuntimeReceipt { state: state.to_owned(), ..base }
            }
        };
        Ok(Some(state))
    }

    fn stop(
        &self,
        bot_id: &str,
        submission_id: &str,
        _intent_id: &str,
        publication: Option<&BotPeerPublication>,
    ) -> Result<String, String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let outcome = run_sync(self.sessions.stop_linked_work(bot_id, submission_id))?;
        Ok(match outcome {
            BotLinkedWorkStopOutcome::Stopped => "stopped",
            BotLinkedWorkStopOutcome::AlreadyFinished => "already_finished",
            BotLinkedWorkStopOutcome::NotRunning => "not_running",
            BotLinkedWorkStopOutcome::MixedInputs => "mixed_inputs",
            BotLinkedWorkStopOutcome::Uncertain => "uncertain",
        }
        .to_owned())
    }

    fn row(
        &self,
        bot_id: &str,
        event_id: &str,
        row: &BotPeerConversationRow,
        publication: Option<&BotPeerPublication>,
    ) -> Result<(), String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let conversation = run_sync(self.sessions.conversation(bot_id))?;
        if conversation.submission_by_request(event_id).map_err(|e| e.to_string())?.is_some() {
            return Ok(());
        }
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let mut data = serde_json::json!({
            "exchangeId": row.exchange_id,
            "direction": row.direction,
            "peerBotId": row.peer_bot_id,
            "peerName": row.peer_name,
            "messageKind": row.message_kind,
        });
        if row.is_final {
            data["final"] = serde_json::Value::Bool(true);
        }
        if row.at >= 0 {
            data["at"] = serde_json::from_str::<serde_json::Value>(&row.at.to_string()).map_err(|e| e.to_string())?;
        }
        run_sync(self.sessions.append_entry(
            bot_id,
            aiden_bot_runtime::live_projection::BOT_PEER_MESSAGE_ENTRY_KIND,
            Some(data),
            None,
        ))?;
        Ok(())
    }

    fn evidence(
        &self,
        bot_id: &str,
        submission_id: &str,
        kind: &str,
        publication: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeEvidence>, String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let kind = match kind {
            "source" => LinkedWorkEvidenceKind::Source,
            "result" => LinkedWorkEvidenceKind::Result,
            _ => return Err("Invalid exchange evidence.".to_owned()),
        };
        let evidence: Option<BotLinkedWorkEvidence> =
            run_sync(self.sessions.read_linked_work_evidence(bot_id, submission_id, kind))?;
        if let Some(p) = publication {
            p.assert_current()?;
        }
        Ok(evidence.map(|evidence| BotPeerRuntimeEvidence {
            submission_id: evidence.submission_id,
            entry_id: evidence.entry_id,
            text: evidence.text,
            truncated: evidence.truncated,
            created_at: evidence.created_at,
        }))
    }
}

// ── Open-work links port ──────────────────────────────────────────────────────────────────────

struct PeerPublicationGuard<'a>(&'a BotPeerPublication);

impl PublicationGuard for PeerPublicationGuard<'_> {
    fn assert_current(&self) -> Result<(), String> {
        self.0.assert_current()
    }
}

struct DesktopPeerLinks {
    work: Arc<BotOpenWorkService>,
    bot_store: Arc<aiden_bots::bot_store::BotStore>,
    service: Arc<Mutex<Option<BotPeerService>>>,
}

impl BotPeerLinksPort for DesktopPeerLinks {
    fn cleanup(&self, live_exchange_ids: &[String]) -> Result<(), String> {
        let live: std::collections::HashSet<&str> = live_exchange_ids.iter().map(String::as_str).collect();
        for bot in self.bot_store.list().map_err(|e| e.to_string())? {
            for reservation in self.work.peer_reservations(&bot.id)? {
                if !live.contains(reservation.exchange_id.as_str()) {
                    self.work.release_peer_reservation(&bot.id, &reservation.exchange_id, reservation.expires_at)?;
                }
            }
        }
        Ok(())
    }

    fn reserve(
        &self,
        exchange_id: &str,
        sender: &BotPeerSourceFacts,
        recipient: &BotPeerIdentity,
        title: &str,
        expires_at: i64,
        publication: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        let sender_guard =
            publication.sender.as_ref().ok_or_else(|| "The peer reservation has no current owners.".to_owned())?;
        let recipient_guard =
            publication.recipient.as_ref().ok_or_else(|| "The peer reservation has no current owners.".to_owned())?;
        self.work.reserve_peer(
            &sender.bot_id,
            PeerReservationInput {
                exchange_id: exchange_id.to_owned(),
                role: "outgoing".to_owned(),
                peer_bot_id: recipient.bot_id.clone(),
                title: title.to_owned(),
                expires_at,
                submission_id: Some(sender.submission_id.clone()),
                entry_id: Some(sender.entry_id.clone()),
            },
            Some(&PeerPublicationGuard(sender_guard)),
        )?;
        if let Err(error) = self.work.reserve_peer(
            &recipient.bot_id,
            PeerReservationInput {
                exchange_id: exchange_id.to_owned(),
                role: "incoming".to_owned(),
                peer_bot_id: sender.bot_id.clone(),
                title: title.to_owned(),
                expires_at,
                submission_id: None,
                entry_id: None,
            },
            Some(&PeerPublicationGuard(recipient_guard)),
        ) {
            drop(self.work.discard_peer_reservation(&sender.bot_id, exchange_id));
            return Err(error);
        }
        Ok(())
    }

    fn activate(
        &self,
        exchange_id: &str,
        sender_bot_id: &str,
        recipient_bot_id: &str,
        submission_id: Option<&str>,
        entry_id: Option<&str>,
        publication: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        if let Some(sender) = &publication.sender {
            self.work.activate_peer(sender_bot_id, exchange_id, None, Some(&PeerPublicationGuard(sender)))?;
        }
        if let Some(recipient) = &publication.recipient {
            let source = submission_id.zip(entry_id).map(|(sub, ent)| (sub.to_owned(), ent.to_owned()));
            self.work.activate_peer(recipient_bot_id, exchange_id, source, Some(&PeerPublicationGuard(recipient)))?;
        }
        Ok(())
    }

    fn outcome(
        &self,
        exchange_id: &str,
        sender_bot_id: &str,
        recipient_bot_id: &str,
        publication: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        let guard = publication.sender.as_ref().or(publication.recipient.as_ref());
        let Some(guard) = guard else { return Ok(()) };
        guard.assert_current()?;
        let service = lock(&self.service).clone();
        let Some(service) = service else { return Ok(()) };
        let Some(current) = service.exchange(&guard.bot_id, exchange_id)? else { return Ok(()) };
        let Some(result) = current.result else { return Ok(()) };
        if let Some(sender) = &publication.sender {
            self.work.complete_peer(
                sender_bot_id,
                exchange_id,
                &result.outcome,
                result.created_at,
                Some(&PeerPublicationGuard(sender)),
            )?;
        }
        if let Some(recipient) = &publication.recipient {
            self.work.complete_peer(
                recipient_bot_id,
                exchange_id,
                &result.outcome,
                result.created_at,
                Some(&PeerPublicationGuard(recipient)),
            )?;
        }
        Ok(())
    }
}

// ── Wake timers on the long-lived peer runtime ────────────────────────────────────────────────

#[derive(Default)]
struct TokioPeerTimers {
    next: AtomicU64,
    /// The timers still waiting or running: a task takes itself out when it ends.
    tasks: Arc<Mutex<HashMap<u64, tokio::task::JoinHandle<()>>>>,
}

impl BotPeerWakeTimers for TokioPeerTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let waiting = Arc::clone(&self.tasks);
        // Held until the task is listed, so one that ends at once still finds itself.
        let mut tasks = lock(&self.tasks);
        let task = peer_runtime().handle().spawn(async move {
            if ms > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            callback();
            drop(lock(&waiting).remove(&handle));
        });
        tasks.insert(handle, task);
        handle
    }

    fn clear(&self, handle: u64) {
        if let Some(task) = lock(&self.tasks).remove(&handle) {
            task.abort();
        }
    }
}

// ── Desktop peers service ─────────────────────────────────────────────────────────────────────

/// The desktop's Bot peer messaging service: the real [`BotPeerService`], its wake scheduler, and
/// the runtime + links ports behind it. Exposed to both the IPC `bots:peers:*` handlers and Remote
/// Access (`RemoteBotPeersHost`).
pub struct DesktopBotPeersService {
    runtime: Arc<DesktopBotRuntime>,
    service: BotPeerService,
    scheduler: BotPeerWakeScheduler,
    started: AtomicBool,
    /// What the peer links call back into, which is `service` itself.
    links_service: Arc<Mutex<Option<BotPeerService>>>,
}

impl Drop for DesktopBotPeersService {
    /// The wake timers and the links refer back to the service, which would never be freed.
    fn drop(&mut self) {
        self.stop();
        let service = lock(&self.links_service).take();
        drop(service);
    }
}

impl DesktopBotPeersService {
    /// Compose the real peer service over the desktop runtime's protected stores and session service.
    /// The one peers service of this app: the window and Remote Access must see the same exchanges.
    pub fn shared(runtime: &Arc<DesktopBotRuntime>) -> Arc<Self> {
        let mut slot = runtime.peers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(service) = slot.upgrade() {
            return service;
        }
        let service = Self::new(runtime);
        *slot = Arc::downgrade(&service);
        service
    }

    pub fn new(runtime: &Arc<DesktopBotRuntime>) -> Arc<Self> {
        let profile_dir = runtime.profile_dir.clone();
        let bot_store = Arc::clone(&runtime.bot_store);
        let routine_models: Arc<BotRoutineModelService> = Arc::clone(&runtime.routine_models);
        let open_work = Arc::clone(&runtime.open_work);
        let capability_store: Arc<BotCapabilityStore> = Arc::clone(&runtime.capability_store);
        let delivery_funnel = Arc::clone(&runtime.services.delivery_funnel);
        // The clock that stamps the asking turn: an exchange expires on its time.
        let clock = Arc::clone(&runtime.tool_ctx.clock);

        let service_slot: Arc<Mutex<Option<BotPeerService>>> = Arc::default();

        let identity_profile = profile_dir.clone();
        let identity_store = Arc::clone(&bot_store);
        let identity = Arc::new(move |bot_id: &str| -> Result<Option<BotPeerHostIdentity>, String> {
            let Some(bot) = identity_store.get(bot_id).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let pending_delete =
                aiden_bot_runtime::bot_session_service::bot_session_deletion_pending(&identity_profile, bot_id)?;
            Ok(Some(BotPeerHostIdentity {
                bot_id: bot.id,
                name: bot.name,
                incarnation: bot.created_at.to_string(),
                active: !pending_delete,
            }))
        });

        let directory_profile = profile_dir.clone();
        let directory_store = Arc::clone(&bot_store);
        let directory = Arc::new(move || -> Result<Vec<BotPeerHostIdentity>, String> {
            let mut identities = Vec::new();
            for bot in directory_store.list().map_err(|e| e.to_string())? {
                let pending_delete =
                    aiden_bot_runtime::bot_session_service::bot_session_deletion_pending(&directory_profile, &bot.id)?;
                identities.push(BotPeerHostIdentity {
                    bot_id: bot.id,
                    name: bot.name,
                    incarnation: bot.created_at.to_string(),
                    active: !pending_delete,
                });
            }
            Ok(identities)
        });

        let verified_models = Arc::clone(&routine_models);
        let verified_reply = Arc::new(move |bot_id: &str, claim_id: &str, task_id: &str, digest: &str| {
            verified_models.observed_response(bot_id, claim_id, task_id, digest)
        });

        let root_models = Arc::clone(&routine_models);
        let root = Arc::new(move |source: &BotPeerSourceFacts| -> Result<(String, i64), String> {
            let expiry = root_models.reserve_peer_root(&source.bot_id, &source.claim_id, &source.request_id)?;
            Ok((expiry.id, expiry.expires_at))
        });

        let runtime_port: Arc<dyn BotPeerRuntimePort> =
            Arc::new(DesktopPeerRuntime { sessions: runtime.sessions.clone() });
        let links: Arc<dyn BotPeerLinksPort> = Arc::new(DesktopPeerLinks {
            work: open_work,
            bot_store: Arc::clone(&bot_store),
            service: Arc::clone(&service_slot),
        });

        let final_delivery = Arc::new(move |input: &BotPeerFinalDelivery, publication: Option<&BotPeerPublication>| {
            let publication: Option<Arc<dyn BotDeliveryPublication>> = publication.map(|peer| {
                let assert = peer.assert_current.clone();
                Arc::new(FnPublication::new(Some(peer.bot_id.clone()), move || assert()))
                    as Arc<dyn BotDeliveryPublication>
            });
            let delivery = BotDeliveryInput {
                bot_id: input.bot_id.clone(),
                class: BotDeliveryClass::PeerResult,
                required_capability: None,
                dedupe_key: format!("peer-root:{}", input.root_id),
                title: input.title.clone(),
                body: input.text.clone(),
                status: input.status.clone(),
                routine_task: None,
                request_id: Some(input.root_id.clone()),
                chat_id: None,
                quiet: input.quiet.then_some(true),
                publication,
            };
            delivery_funnel.deliver(&delivery).map(|_outcome| ())
        });

        let panel_changes = runtime.panel_changes.clone();
        let service = BotPeerService::new(BotPeerServiceOptions {
            persistence: Arc::new(DesktopPeerPersistence { store: capability_store }),
            identity,
            directory,
            verified_reply,
            root,
            runtime: runtime_port,
            links,
            final_delivery,
            available: Arc::new(|| true),
            now: Arc::new(move || clock.now_ms()),
            changed: Some(Arc::new(move |bot_ids: &[String]| {
                for bot_id in bot_ids {
                    panel_changes.add(bot_id, &[BotPanelPart::OpenWork], None);
                }
            })),
        });
        *lock(&service_slot) = Some(service.clone());

        let run_service = service.clone();
        let scheduler = BotPeerWakeScheduler::new(BotPeerWakeSchedulerOptions {
            run: Arc::new(move || run_service.reconcile()),
            on_error: Some(Arc::new(|error: String| {
                eprintln!("[bots] Bot messaging reconciliation failed: {error}");
            })),
            busy_ms: 2_000,
            idle_ms: 60_000,
            timers: Arc::new(TokioPeerTimers::default()),
        });

        Arc::new(Self {
            runtime: Arc::clone(runtime),
            service,
            scheduler,
            started: AtomicBool::new(false),
            links_service: service_slot,
        })
    }

    /// The real composed peer service.
    pub fn service(&self) -> &BotPeerService {
        &self.service
    }

    /// Start the reconcile wake scheduler.
    pub fn start(&self) {
        if !self.started.swap(true, Ordering::SeqCst) {
            self.scheduler.start();
        }
    }

    /// Start the wake scheduler on first use so owed deliveries reconcile without a manual kick.
    fn ensure_started(&self) {
        self.start();
    }

    /// Stop the wake scheduler.
    pub fn stop(&self) {
        self.started.store(false, Ordering::SeqCst);
        self.scheduler.stop();
    }

    /// Wake the reconcile scheduler when it is running.
    pub fn wake(&self) {
        if self.started.load(Ordering::SeqCst) {
            self.scheduler.wake();
        }
    }

    /// Reconcile owed peer work now.
    pub fn reconcile(&self) -> Result<bool, String> {
        self.service.reconcile()
    }

    /// Keep a Bot's answer for the Bot that asked for it (`observeBotPeerReply`).
    pub(super) fn observe_reply(
        &self,
        claim: &BotExecutionClaim,
        task_id: String,
        message: &AssistantMessage,
    ) -> Result<(), String> {
        let text = message.content.iter().filter_map(|part| match part {
            Content::Text(part) => Some(part.text.as_str()),
            _ => None,
        });
        self.service.observe_reply(BotPeerObserveReplyInput {
            bot_id: claim.bot_id.clone(),
            claim_id: claim.id.clone(),
            request_id: claim.request_id.clone(),
            task_id,
            response_digest: bot_response_digest(message),
            text: text.collect::<Vec<_>>().join("\n"),
        })?;
        self.wake();
        Ok(())
    }

    /// Accept a host-issued peer message and wake reconciliation.
    pub fn accept(
        &self,
        token: aiden_bots::peers::authority::BotPeerSourceToken,
        message: BotPeerMessage,
    ) -> Result<aiden_bots::peers::service::BotPeerAcceptResult, String> {
        let result = self.service.accept(token, message)?;
        self.ensure_started();
        self.wake();
        Ok(result)
    }

    fn owner_settings(&self, bot_id: &str) -> Result<Value, String> {
        wire(&self.service.settings(bot_id)?)
    }

    fn owner_catalog(&self, bot_id: &str) -> Result<Value, String> {
        wire(&self.service.catalog(bot_id)?)
    }

    fn parse_mutation(input: &Value) -> Result<BotPeerMutation, String> {
        let raw = serde_json::Value::from(input);
        serde_json::from_value::<BotPeerMutation>(raw).map_err(|_| "Invalid Bot messaging request.".to_owned())
    }

    fn parse_stop(input: &Value) -> Result<BotPeerStopMutation, String> {
        let raw = serde_json::Value::from(input);
        serde_json::from_value::<BotPeerStopMutation>(raw).map_err(|_| "Invalid Bot messaging request.".to_owned())
    }

    fn mutation_result_value(result: BotPeerMutationResult) -> Result<Value, String> {
        match result {
            BotPeerMutationResult::Ok { mutation_id, replayed, snapshot } => {
                let snapshot = serde_json::to_value(&snapshot).map_err(|e| e.to_string())?;
                wire(&serde_json::json!({
                    "ok": true,
                    "mutationId": mutation_id,
                    "replayed": replayed,
                    "snapshot": snapshot,
                }))
            }
            BotPeerMutationResult::Err { code, error, snapshot } => {
                let mut body = serde_json::json!({ "ok": false, "code": code, "error": error });
                if let Some(snapshot) = snapshot {
                    let snapshot = serde_json::to_value(&snapshot).map_err(|e| e.to_string())?;
                    if let Some(map) = body.as_object_mut() {
                        map.insert("snapshot".to_owned(), snapshot);
                    }
                }
                wire(&body)
            }
        }
    }

    fn stop_result_value(result: BotPeerStopResult) -> Result<Value, String> {
        match result {
            BotPeerStopResult::Ok { mutation_id, replayed, exchange } => {
                let exchange = serde_json::to_value(&exchange).map_err(|e| e.to_string())?;
                wire(&serde_json::json!({
                    "ok": true,
                    "mutationId": mutation_id,
                    "replayed": replayed,
                    "exchange": exchange,
                }))
            }
            BotPeerStopResult::Err { code, error } => {
                wire(&serde_json::json!({ "ok": false, "code": code, "error": error }))
            }
        }
    }

    fn owner_exchanges(&self, bot_id: &str) -> Result<Value, String> {
        let mut raw = serde_json::to_value(self.service.exchanges(bot_id)?).map_err(|e| e.to_string())?;
        if let Some(exchanges) = raw.get_mut("exchanges").and_then(serde_json::Value::as_array_mut) {
            for row in exchanges {
                if let Some(obj) = row.as_object_mut() {
                    obj.remove("request");
                    obj.remove("result");
                }
            }
        }
        wire(&raw)
    }

    fn owner_exchange(&self, bot_id: &str, exchange_id: &str) -> Result<Option<Value>, String> {
        let detail: Option<BotPeerExchangeDetail> = self.service.exchange(bot_id, exchange_id)?;
        detail.as_ref().map(wire).transpose()
    }

    fn owner_evidence(&self, bot_id: &str, exchange_id: &str, kind: &str) -> Result<Option<Value>, String> {
        let evidence: Option<BotPeerEvidence> = self.service.evidence(bot_id, exchange_id, kind)?;
        evidence.as_ref().map(wire).transpose()
    }
}

fn invocation_lifetime(lifetime: &BotPeerInvocation) -> BotPeerLifetime {
    let invocation = lifetime.clone();
    BotPeerLifetime {
        signal: BotAbortSignal::new(),
        assert_current: Arc::new(move || {
            invocation.signal.throw_if_aborted()?;
            invocation.assert_current()
        }),
    }
}

async fn remote_lifetime_parts(
    lifetime: &Arc<dyn RemoteBotRequestLifetime>,
) -> Result<((), BotPeerLifetime), HostError> {
    lifetime.assert_current().await?;
    let held = Arc::clone(lifetime);
    let peer = BotPeerLifetime {
        signal: BotAbortSignal::new(),
        assert_current: Arc::new(
            move || {
                if held.is_aborted() { Err("This request ended.".to_owned()) } else { Ok(()) }
            },
        ),
    };
    Ok(((), peer))
}

#[async_trait]
impl BotPeerOwnerPort for DesktopBotPeersService {
    async fn settings(&self, bot_id: &str) -> Result<Value, String> {
        self.owner_settings(bot_id)
    }

    async fn catalog(&self, bot_id: &str) -> Result<Value, String> {
        self.owner_catalog(bot_id)
    }

    async fn mutate(&self, bot_id: &str, input: Value, lifetime: BotPeerInvocation) -> Result<Value, String> {
        lifetime.assert_current()?;
        let command = Self::parse_mutation(&input)?;
        let life = invocation_lifetime(&lifetime);
        // The one shared async Bot mutation gate excludes desktop and Remote changes.
        let _lane = self.runtime.async_mutation_gate.enter(bot_id).await;
        let result = self.service.mutate(bot_id, command, &life);
        lifetime.assert_current()?;
        if result.is_ok() {
            self.ensure_started();
            self.wake();
        }
        Self::mutation_result_value(result)
    }

    async fn exchanges(&self, bot_id: &str) -> Result<Value, String> {
        self.owner_exchanges(bot_id)
    }

    async fn exchange(&self, bot_id: &str, exchange_id: &str) -> Result<Option<Value>, String> {
        self.owner_exchange(bot_id, exchange_id)
    }

    async fn stop(
        &self,
        bot_id: &str,
        exchange_id: &str,
        input: Value,
        lifetime: BotPeerInvocation,
    ) -> Result<Value, String> {
        lifetime.assert_current()?;
        let command = Self::parse_stop(&input)?;
        if command.bot_id != bot_id || command.exchange_id != exchange_id {
            return Err("Invalid Bot messaging request.".to_owned());
        }
        let life = invocation_lifetime(&lifetime);
        let _lane = self.runtime.async_mutation_gate.enter(bot_id).await;
        let result = self.service.stop(bot_id, exchange_id, command, &life);
        lifetime.assert_current()?;
        if result_is_ok(&result) {
            self.ensure_started();
            self.wake();
        }
        Self::stop_result_value(result)
    }

    async fn evidence(
        &self,
        bot_id: &str,
        exchange_id: &str,
        kind: BotPeerEvidenceKind,
    ) -> Result<Option<Value>, String> {
        self.owner_evidence(bot_id, exchange_id, kind.as_str())
    }
}

fn result_is_ok(result: &BotPeerStopResult) -> bool {
    matches!(result, BotPeerStopResult::Ok { .. })
}

impl RemoteBotPeersHost for DesktopBotPeersService {
    fn is_ready(&self) -> bool {
        true
    }

    fn settings<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Value, HostError>> {
        Box::pin(async move { self.owner_settings(bot_id).map_err(host_message) })
    }

    fn catalog<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Value, HostError>> {
        Box::pin(async move { self.owner_catalog(bot_id).map_err(host_message) })
    }

    fn exchanges<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Value, HostError>> {
        Box::pin(async move { self.owner_exchanges(bot_id).map_err(host_message) })
    }

    fn exchange<'a>(&'a self, bot_id: &'a str, exchange_id: &'a str) -> BoxFut<'a, Result<Option<Value>, HostError>> {
        Box::pin(async move { self.owner_exchange(bot_id, exchange_id).map_err(host_message) })
    }

    fn evidence<'a>(
        &'a self,
        bot_id: &'a str,
        exchange_id: &'a str,
        kind: &'a str,
    ) -> BoxFut<'a, Result<Option<Value>, HostError>> {
        Box::pin(async move { self.owner_evidence(bot_id, exchange_id, kind).map_err(host_message) })
    }

    fn mutate<'a>(
        &'a self,
        bot_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, Result<Value, HostError>> {
        Box::pin(async move {
            let (_, peer_life) = remote_lifetime_parts(&lifetime).await?;
            let parsed = Self::parse_mutation(command).map_err(host_message)?;
            let _lane = self.runtime.async_mutation_gate.enter(bot_id).await;
            let result = self.service.mutate(bot_id, parsed, &peer_life);
            if lifetime.is_aborted() {
                return Err(HostError::msg("This request ended."));
            }
            if result.is_ok() {
                self.ensure_started();
                self.wake();
            }
            Self::mutation_result_value(result).map_err(host_message)
        })
    }

    fn stop<'a>(
        &'a self,
        bot_id: &'a str,
        exchange_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, Result<Value, HostError>> {
        Box::pin(async move {
            let (_, peer_life) = remote_lifetime_parts(&lifetime).await?;
            let parsed = Self::parse_stop(command).map_err(host_message)?;
            if parsed.bot_id != bot_id || parsed.exchange_id != exchange_id {
                return Err(HostError::msg("Invalid exchange Stop request."));
            }
            let _lane = self.runtime.async_mutation_gate.enter(bot_id).await;
            let result = self.service.stop(bot_id, exchange_id, parsed, &peer_life);
            if lifetime.is_aborted() {
                return Err(HostError::msg("This request ended."));
            }
            if result_is_ok(&result) {
                self.ensure_started();
                self.wake();
            }
            Self::stop_result_value(result).map_err(host_message)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};
    use crate::bots::handlers::DesktopBotHandlers;
    use aiden_bot_handlers::ipc::RendererDocumentOwner;
    use aiden_bots::types::BotAvatarAppearance;
    use aiden_bots::types::BotCreateInput;

    fn test_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        (tmp, App::new(paths, env))
    }

    fn create_bot(runtime: &DesktopBotRuntime, id: &str, name: &str) {
        runtime
            .bot_store
            .create_with_id(
                id,
                &BotCreateInput {
                    name: name.to_owned(),
                    description: None,
                    instructions: "Help the person.".to_owned(),
                    avatar: BotAvatarAppearance::default(),
                },
            )
            .expect("bot created");
    }

    #[test]
    fn desktop_peers_service_persists_pair_mutations_through_the_real_capability_store() {
        let (_tmp, app) = test_app();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot(&runtime, "bot-a", "Alpha");
        create_bot(&runtime, "bot-b", "Beta");
        create_bot(&runtime, "bot-c", "Gamma");

        let peers = DesktopBotPeersService::new(&runtime);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let settings = rt.block_on(BotPeerOwnerPort::settings(peers.as_ref(), "bot-a")).expect("settings");
        assert_eq!(settings.get("botId").and_then(Value::as_str), Some("bot-a"));
        let revision = settings.get("revision").and_then(Value::as_str).expect("revision").to_owned();

        let catalog = rt.block_on(BotPeerOwnerPort::catalog(peers.as_ref(), "bot-a")).expect("catalog");
        assert_eq!(catalog.get("botId").and_then(Value::as_str), Some("bot-a"));
        let catalog_revision = catalog.get("revision").and_then(Value::as_str).expect("catalog revision").to_owned();
        let candidate_ids: Vec<&str> = catalog
            .get("bots")
            .and_then(Value::as_array)
            .expect("bots")
            .iter()
            .filter_map(|row| row.get("botId").and_then(Value::as_str))
            .collect();
        assert!(candidate_ids.contains(&"bot-b"));
        assert!(!candidate_ids.contains(&"bot-a"));

        // A real mutate through the owner port persists protected peer state and returns a snapshot.
        let mutation = aiden_json::json!({
            "action": "describe",
            "botId": "bot-a",
            "mutationId": "00000000-0000-4000-8000-000000000001",
            "expectedRevision": revision,
            "routingDescription": "Ask Beta about releases.",
        });
        let lifetime = BotPeerInvocation {
            signal: aiden_bot_handlers::ipc::HandlerAbortSignal::new(),
            assert_current: Arc::new(|| Ok(())),
        };
        let result =
            rt.block_on(BotPeerOwnerPort::mutate(peers.as_ref(), "bot-a", mutation, lifetime)).expect("mutate result");
        assert_eq!(result.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(
            result.get("snapshot").and_then(|s| s.get("routingDescription")).and_then(Value::as_str),
            Some("Ask Beta about releases.")
        );
        let persisted = runtime
            .capability_store
            .get_peer_messaging_state()
            .expect("peer state")
            .expect("protected peer state was written");
        assert!(persisted.contains("Ask Beta about releases."));

        // Approve Beta as a peer through the IPC port, and read it back.
        let revision_after = result
            .get("snapshot")
            .and_then(|s| s.get("revision"))
            .and_then(Value::as_str)
            .expect("revision")
            .to_owned();
        let approve = aiden_json::json!({
            "action": "approve",
            "botId": "bot-a",
            "mutationId": "00000000-0000-4000-8000-000000000002",
            "expectedRevision": revision_after,
            "catalogRevision": catalog_revision,
            "peerBotId": "bot-b",
        });
        let lifetime = BotPeerInvocation {
            signal: aiden_bot_handlers::ipc::HandlerAbortSignal::new(),
            assert_current: Arc::new(|| Ok(())),
        };
        let approved =
            rt.block_on(BotPeerOwnerPort::mutate(peers.as_ref(), "bot-a", approve, lifetime)).expect("approve result");
        assert_eq!(approved.get("ok").and_then(Value::as_bool), Some(true));
        let pairs = approved.get("snapshot").and_then(|s| s.get("pairs")).and_then(Value::as_array).expect("pairs");
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].get("peer").and_then(|p| p.get("botId")).and_then(Value::as_str), Some("bot-b"));

        // The Remote host answers the same owner view.
        let remote_settings =
            rt.block_on(RemoteBotPeersHost::settings(peers.as_ref(), "bot-a")).expect("remote settings");
        assert_eq!(remote_settings.get("botId").and_then(Value::as_str), Some("bot-a"));
        assert_eq!(remote_settings.get("pairs").and_then(Value::as_array).map(Vec::len), Some(1));

        let exchanges = rt.block_on(BotPeerOwnerPort::exchanges(peers.as_ref(), "bot-a")).expect("exchanges");
        assert_eq!(exchanges.get("botId").and_then(Value::as_str), Some("bot-a"));
        assert!(exchanges.get("exchanges").and_then(Value::as_array).is_some_and(Vec::is_empty));
        assert!(
            rt.block_on(BotPeerOwnerPort::exchange(peers.as_ref(), "bot-a", "missing")).expect("exchange").is_none()
        );
        let evidence = rt
            .block_on(BotPeerOwnerPort::evidence(peers.as_ref(), "bot-a", "missing", BotPeerEvidenceKind::Source))
            .expect("evidence");
        assert!(evidence.is_none());
        peers.stop();
    }

    #[test]
    fn bot_peers_ipc_handlers_are_mounted_and_handle_real_requests() {
        let (_tmp, app) = test_app();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        create_bot(&runtime, "bot-a", "Alpha");
        create_bot(&runtime, "bot-b", "Beta");
        let handlers: Arc<DesktopBotHandlers> = app.services.bots.handlers.clone();
        // Every peers channel is registered on the real handler bundle.
        for action in ["settings", "catalog", "mutate", "exchanges", "exchange", "stop", "evidence"] {
            let channel = format!("bots:peers:{action}");
            assert!(handlers.handlers.registry().contains(&channel), "{channel} must be mounted");
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let (settings, catalog) = rt.block_on(async {
            let settings = handlers
                .invoke(
                    "bots:peers:settings",
                    RendererDocumentOwner::always_live(),
                    aiden_json::json!({ "botId": "bot-a" }),
                )
                .await
                .expect("settings via ipc");
            let catalog = handlers
                .invoke(
                    "bots:peers:catalog",
                    RendererDocumentOwner::always_live(),
                    aiden_json::json!({ "botId": "bot-a" }),
                )
                .await
                .expect("catalog via ipc");
            (settings, catalog)
        });
        assert_eq!(settings.get("botId").and_then(Value::as_str), Some("bot-a"));
        assert_eq!(catalog.get("botId").and_then(Value::as_str), Some("bot-a"));
        drop(rt);
    }

    #[test]
    fn peer_approve_active_access_and_revoke_lifecycle() {
        use crate::bots::runtime::DESKTOP_AUDIENCE_ID;
        use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
        use aiden_bots::peers::authority::{BotPeerSourceAuthority, issue_bot_peer_source};
        use aiden_bots::routine_models::BotRoutineClaimInput;

        let (_tmp, mut app) = test_app();
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save provider");
        app.reload_providers();
        let runtime = Arc::clone(&app.services.bots.runtime);
        runtime.app_service.initialize().expect("bot application initializes");
        app.services.bots.acknowledge_notice("continue_full", false).expect("notice");
        let catalog = runtime.capability_catalog_snapshot().expect("catalog");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
            .expect("provider in catalog");

        let make_bot = |name: &str| {
            runtime
                .app_service
                .create_bot(CreateBotApplicationInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: None,
                    bot: BotCreateInput::new(name, "Collaborate with approved peers."),
                    access: Some(AppBotAccessUpdate {
                        access_mode: "full".to_owned(),
                        catalog_revision: catalog.catalog.revision.clone(),
                        confirmed_foreground: Some(true),
                        provider_id: Some(provider_id.clone()),
                        model_id: Some(model_id.clone()),
                        vision_model: None,
                        web_search_enabled: None,
                        custom: None,
                    }),
                    grant_full_web_search: false,
                    preset_id: None,
                    source: None,
                })
                .expect("create_bot")
        };
        let bot_a = make_bot("Alpha");
        let bot_b = make_bot("Beta");

        let claim = runtime
            .routine_models
            .claim(
                &bot_a.id,
                &BotRoutineClaimInput {
                    request_id: "req-peer-lifecycle".to_owned(),
                    peer_origin: None,
                    routine_origin: None,
                    connector_server_id: None,
                    connector_restriction: None,
                    scheduled_for: None,
                    timezone: None,
                    retry_of: None,
                    expected_choice_hash: None,
                },
            )
            .expect("admit claim for peer source");

        let mint_token = |call_id: &str| {
            let facts = BotPeerSourceFacts {
                bot_id: bot_a.id.clone(),
                bot_incarnation: bot_a.created_at.to_string(),
                claim_id: claim.id.clone(),
                request_id: claim.request_id.clone(),
                scope_id: "scope-1".to_owned(),
                task_id: "task-1".to_owned(),
                call_id: call_id.to_owned(),
                submission_id: "1".to_owned(),
                entry_id: "1".to_owned(),
                quiet: None,
                root: claim.root.clone(),
                peer: None,
                watch: None,
            };
            issue_bot_peer_source(BotPeerSourceAuthority {
                facts,
                signal: BotAbortSignal::new(),
                assert_current: Arc::new(|| Ok(())),
            })
        };

        let handlers: Arc<DesktopBotHandlers> = app.services.bots.handlers.clone();
        let peers = Arc::clone(&handlers.peers);
        let owner = RendererDocumentOwner::always_live();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");

        // 1. Before approval, peer messaging is refused.
        let unapproved = peers.service().accept(
            mint_token("call-before-approve"),
            BotPeerMessage {
                peer_id: "00000000-0000-4000-8000-000000000099".to_owned(),
                kind: "request".to_owned(),
                title: "Before approval".to_owned(),
                text: "Should be refused.".to_owned(),
                exchange_id: None,
            },
        );
        let unapproved_err = unapproved.expect_err("unapproved peer must be refused");
        assert!(unapproved_err.contains("no longer approved"), "unexpected refusal before approval: {unapproved_err}");

        // 2. Approve Beta as a peer of Alpha through the real IPC handler.
        let (pair_id, pair_revision, rev_after_approve) = rt.block_on(async {
            let settings = handlers
                .invoke("bots:peers:settings", owner.clone(), aiden_json::json!({ "botId": bot_a.id }))
                .await
                .expect("initial settings");
            let expected_revision =
                settings.get("revision").and_then(Value::as_str).expect("initial revision").to_owned();
            let peer_catalog = handlers
                .invoke("bots:peers:catalog", owner.clone(), aiden_json::json!({ "botId": bot_a.id }))
                .await
                .expect("peer catalog");
            let catalog_revision =
                peer_catalog.get("revision").and_then(Value::as_str).expect("catalog revision").to_owned();

            let approved = handlers
                .invoke(
                    "bots:peers:mutate",
                    owner.clone(),
                    aiden_json::json!({
                        "botId": bot_a.id,
                        "action": "approve",
                        "mutationId": "00000000-0000-4000-8000-000000000101",
                        "expectedRevision": expected_revision,
                        "catalogRevision": catalog_revision,
                        "peerBotId": bot_b.id,
                    }),
                )
                .await
                .expect("approve peer");
            assert_eq!(approved.get("ok").and_then(Value::as_bool), Some(true));
            let snapshot = approved.get("snapshot").expect("snapshot");
            let pairs = snapshot.get("pairs").and_then(Value::as_array).expect("pairs");
            assert_eq!(pairs.len(), 1);
            let pair_id = pairs[0].get("id").and_then(Value::as_str).expect("pair id").to_owned();
            let pair_revision = pairs[0].get("revision").and_then(Value::as_str).expect("pair revision").to_owned();
            let next_rev = snapshot.get("revision").and_then(Value::as_str).expect("next revision").to_owned();

            // Counterpart Beta and Remote Access both observe the active pair.
            let beta_settings = handlers
                .invoke("bots:peers:settings", owner.clone(), aiden_json::json!({ "botId": bot_b.id }))
                .await
                .expect("beta settings");
            assert_eq!(beta_settings.get("pairs").and_then(Value::as_array).map(Vec::len), Some(1));
            let remote_settings =
                RemoteBotPeersHost::settings(peers.as_ref(), &bot_a.id).await.expect("remote settings");
            assert_eq!(remote_settings.get("pairs").and_then(Value::as_array).map(Vec::len), Some(1));

            (pair_id, pair_revision, next_rev)
        });

        // 3. Active peer access: Alpha sends a real peer message to Beta and both Bots observe the exchange.
        let accepted = peers
            .service()
            .accept(
                mint_token("call-active-peer"),
                BotPeerMessage {
                    peer_id: pair_id.clone(),
                    kind: "request".to_owned(),
                    title: "Release check".to_owned(),
                    text: "Verify the changelog before shipping.".to_owned(),
                    exchange_id: None,
                },
            )
            .expect("approved peer message must be accepted");
        assert!(!accepted.replayed);

        rt.block_on(async {
            let alpha_exchanges = handlers
                .invoke("bots:peers:exchanges", owner.clone(), aiden_json::json!({ "botId": bot_a.id }))
                .await
                .expect("alpha exchanges");
            let rows = alpha_exchanges.get("exchanges").and_then(Value::as_array).expect("exchanges array");
            assert!(
                rows.iter().any(|row| row.get("id").and_then(Value::as_str) == Some(accepted.exchange_id.as_str())),
                "accepted exchange must appear on Alpha: {rows:?}"
            );
            let beta_exchange = handlers
                .invoke(
                    "bots:peers:exchange",
                    owner.clone(),
                    aiden_json::json!({ "botId": bot_b.id, "exchangeId": accepted.exchange_id }),
                )
                .await
                .expect("beta exchange");
            assert_eq!(beta_exchange.get("id").and_then(Value::as_str), Some(accepted.exchange_id.as_str()));
        });

        // Freshly reconstructed service reads the same active pair & exchange from the protected capability store.
        let reloaded_active = DesktopBotPeersService::new(&runtime);
        assert_eq!(reloaded_active.service().settings(&bot_a.id).expect("reloaded settings").pairs.len(), 1);
        assert!(reloaded_active.service().exchange(&bot_a.id, &accepted.exchange_id).expect("reloaded ex").is_some());
        reloaded_active.stop();

        // 4. Revoke the pair through the real IPC handler (and verify idempotent replay + stale-revision conflict).
        rt.block_on(async {
            let revoke_cmd = aiden_json::json!({
                "botId": bot_a.id,
                "action": "revoke",
                "mutationId": "00000000-0000-4000-8000-000000000102",
                "expectedRevision": rev_after_approve,
                "pairId": pair_id,
                "pairRevision": pair_revision,
            });
            let revoked =
                handlers.invoke("bots:peers:mutate", owner.clone(), revoke_cmd.clone()).await.expect("revoke peer");
            assert_eq!(revoked.get("ok").and_then(Value::as_bool), Some(true));
            assert_eq!(revoked.get("replayed").and_then(Value::as_bool), Some(false));
            assert!(
                revoked
                    .get("snapshot")
                    .and_then(|s| s.get("pairs"))
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty),
                "revoked pair must be removed from Alpha's active pairs"
            );

            // Replaying the same mutationId observes the already-applied revoke without failing.
            let replayed =
                handlers.invoke("bots:peers:mutate", owner.clone(), revoke_cmd).await.expect("replay revoke");
            assert_eq!(replayed.get("ok").and_then(Value::as_bool), Some(true));
            assert_eq!(replayed.get("replayed").and_then(Value::as_bool), Some(true));

            // Counterpart Beta and Remote Access also observe zero active pairs immediately.
            let beta_after = handlers
                .invoke("bots:peers:settings", owner.clone(), aiden_json::json!({ "botId": bot_b.id }))
                .await
                .expect("beta settings after revoke");
            assert!(
                beta_after.get("pairs").and_then(Value::as_array).is_some_and(Vec::is_empty),
                "Beta must see zero active pairs after revoke"
            );
            let remote_after =
                RemoteBotPeersHost::settings(peers.as_ref(), &bot_a.id).await.expect("remote after revoke");
            assert!(remote_after.get("pairs").and_then(Value::as_array).is_some_and(Vec::is_empty));

            // A new revoke using the stale pairRevision is refused as a conflict.
            let rev_after_revoke = revoked
                .get("snapshot")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_str)
                .expect("rev after revoke")
                .to_owned();
            let stale = handlers
                .invoke(
                    "bots:peers:mutate",
                    owner,
                    aiden_json::json!({
                        "botId": bot_a.id,
                        "action": "revoke",
                        "mutationId": "00000000-0000-4000-8000-000000000103",
                        "expectedRevision": rev_after_revoke,
                        "pairId": pair_id,
                        "pairRevision": pair_revision,
                    }),
                )
                .await
                .expect("stale revoke");
            assert_eq!(stale.get("ok").and_then(Value::as_bool), Some(false));
            assert_eq!(stale.get("code").and_then(Value::as_str), Some("conflict"));
        });

        // 5. After revocation, peer access is refused both on the live service and after reloading from disk.
        let refused_live = peers.service().accept(
            mint_token("call-after-revoke-live"),
            BotPeerMessage {
                peer_id: pair_id.clone(),
                kind: "request".to_owned(),
                title: "After revoke".to_owned(),
                text: "Must be refused now.".to_owned(),
                exchange_id: None,
            },
        );
        let refused_err = refused_live.expect_err("revoked peer must be refused");
        assert!(refused_err.contains("no longer approved"), "unexpected refusal after revoke: {refused_err}");

        let reloaded_revoked = DesktopBotPeersService::new(&runtime);
        assert!(reloaded_revoked.service().settings(&bot_a.id).expect("reloaded settings").pairs.is_empty());
        assert!(reloaded_revoked.service().settings(&bot_b.id).expect("reloaded beta").pairs.is_empty());
        let refused_reloaded = reloaded_revoked.service().accept(
            mint_token("call-after-revoke-reload"),
            BotPeerMessage {
                peer_id: pair_id,
                kind: "request".to_owned(),
                title: "After reload".to_owned(),
                text: "Must stay refused after reload.".to_owned(),
                exchange_id: None,
            },
        );
        assert!(refused_reloaded.is_err(), "revocation must persist across service reconstruction");
        reloaded_revoked.stop();
        peers.stop();
        app.services.bots.shutdown();
    }
}
