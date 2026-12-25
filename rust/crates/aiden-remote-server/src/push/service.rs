//! Who hears about what (`main/services/push/push-service.ts`), shared by the desktop app and
//! `aiden serve`: grants, preferences, one sealed preview per phone, forgotten dead tokens, and
//! the Live Activity tokens, which live only in memory.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_remote_crypto::{PushPreview, RandomSource, push_pairing_tag, seal_push_preview};
use aiden_remote_host::HostResult;
use aiden_remote_host::host_runs::{HostRunPendingPrompt, HostRunSummary};
use aiden_remote_host::state::{PushDevice, StateRegistry, StoredPush};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_proto::push::{ApnsEnvironment, PushPlatform, PushRegistration};
use futures_util::future::join_all;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::client::{PushOutcome, PushSender};
use super::contract::{AlertChannel, LiveActivityUpdate, PushAlertKind, RelaySendRequest};
use super::events::{PushEvent, encode_safe_deep_link_id, events_for_run_change, live_activity_update};

const MAX_DEDUPE_KEYS: usize = 1_000;
/// Live Activities one phone may have.
pub const MAX_LIVE_ACTIVITIES_PER_DEVICE: usize = 16;

/// `PushRegistry`: the paired phones that asked for alerts.
pub trait PushRegistry: Send + Sync {
    /// `listPushDevices()`.
    fn list_push_devices(&self) -> BoxFut<'_, HostResult<Vec<PushDevice>>>;
    /// `setDevicePush(deviceId, push)`.
    fn set_device_push<'a>(
        &'a self,
        device_id: &'a str,
        registration: PushRegistration,
    ) -> BoxFut<'a, HostResult<StoredPush>>;
    /// `clearDevicePush(deviceId, expectedToken?)`: whether a registration was removed.
    fn clear_device_push<'a>(
        &'a self,
        device_id: &'a str,
        expected_token: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<bool>>;
}

impl PushRegistry for StateRegistry {
    fn list_push_devices(&self) -> BoxFut<'_, HostResult<Vec<PushDevice>>> {
        Box::pin(Self::list_push_devices(self))
    }
    fn set_device_push<'a>(
        &'a self,
        device_id: &'a str,
        registration: PushRegistration,
    ) -> BoxFut<'a, HostResult<StoredPush>> {
        Box::pin(Self::set_device_push(self, device_id, registration))
    }
    fn clear_device_push<'a>(
        &'a self,
        device_id: &'a str,
        expected_token: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(Self::clear_device_push(self, device_id, expected_token))
    }
}

/// The chats a phone may hear about. Bots' chats and chats of workspaces hidden from Remote are
/// not among them.
pub trait PushChats: Send + Sync {
    /// The chat's title, or `None` when phones may not see it.
    fn visible_title<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, Option<String>>;
}

struct LiveActivity {
    run_id: String,
    device_id: String,
    token: String,
}

#[derive(Default)]
struct Memory {
    sent: HashSet<String>,
    sent_order: VecDeque<String>,
    runs: HashMap<String, HostRunSummary>,
    /// The last queued change of each run; the next waits for it.
    tails: HashMap<String, (u64, oneshot::Receiver<()>)>,
    next_change: u64,
    live: Vec<LiveActivity>,
}

struct Inner {
    registry: Arc<dyn PushRegistry>,
    sender: Arc<dyn PushSender>,
    random: Arc<dyn RandomSource>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    instance_id: String,
    memory: Mutex<Memory>,
    /// Cancelled while Remote Access is off; sends in flight end with it.
    session: Mutex<CancellationToken>,
}

/// `createPushService(...)`. Cheap to clone.
#[derive(Clone)]
pub struct PushService(Arc<Inner>);

/// What a push service is made of.
pub struct PushServiceDeps {
    /// The paired phones.
    pub registry: Arc<dyn PushRegistry>,
    /// The relay.
    pub sender: Arc<dyn PushSender>,
    /// Nonces.
    pub random: Arc<dyn RandomSource>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// This computer, for the links alerts open.
    pub instance_id: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn has(device: &PushDevice, grant: &str) -> bool {
    device.capabilities.iter().any(|held| held.as_str() == grant)
}

fn environment(push: &StoredPush) -> ApnsEnvironment {
    push.registration.apns_environment.unwrap_or(ApnsEnvironment::Production)
}

impl PushService {
    /// A service over `deps`, on until [`Self::suspend`].
    pub fn new(deps: PushServiceDeps) -> Self {
        let PushServiceDeps { registry, sender, random, now, instance_id } = deps;
        Self(Arc::new(Inner {
            registry,
            sender,
            random,
            now,
            instance_id,
            memory: Mutex::default(),
            session: Mutex::default(),
        }))
    }

    /// The registry this service reads.
    pub fn registry(&self) -> &Arc<dyn PushRegistry> {
        &self.0.registry
    }

    /// Whether a relay is set up. While it isn't, phones are never offered alerts.
    pub fn is_configured(&self) -> bool {
        self.0.sender.is_configured()
    }

    /// Whether an event would be sent now: a relay is set up and [`Self::suspend`] was not called.
    pub fn is_on(&self) -> bool {
        self.is_configured() && !self.session().is_cancelled()
    }

    /// `dispose()`: ends sends in flight and forgets the runs, keys and Live Activities.
    pub fn suspend(&self) {
        lock(&self.0.session).cancel();
        let mut memory = lock(&self.0.memory);
        // Changes still queued compare their number, so numbers are never used again.
        *memory = Memory { next_change: memory.next_change, ..Memory::default() };
    }

    /// Sends again after [`Self::suspend`] (Remote Access is back on).
    pub fn resume(&self) {
        let mut session = lock(&self.0.session);
        if session.is_cancelled() {
            *session = CancellationToken::new();
        }
    }

    fn session(&self) -> CancellationToken {
        lock(&self.0.session).clone()
    }

    async fn send(&self, session: &CancellationToken, request: RelaySendRequest) -> PushOutcome {
        session.run_until_cancelled(self.0.sender.send(request)).await.unwrap_or(PushOutcome::Dropped)
    }

    async fn send_alert(
        &self,
        session: &CancellationToken,
        device: &PushDevice,
        (kind, thread, preview): (PushAlertKind, &str, &PushPreview),
        (category, time_sensitive): (Option<&'static str>, bool),
    ) -> PushOutcome {
        let push = &device.push.registration;
        let sealed = push.preview_key_bytes().and_then(|key| {
            let pairing = push_pairing_tag(&key).ok()?;
            Some((pairing, seal_push_preview(&key, kind.as_str(), preview, self.0.random.as_ref()).ok()?))
        });
        let Some((pairing, sealed)) = sealed else { return PushOutcome::Dropped };
        let channel = match push.platform {
            PushPlatform::Ios => AlertChannel::Ios { environment: environment(&device.push), category, time_sensitive },
            PushPlatform::Android => AlertChannel::Android { high_priority: time_sensitive },
        };
        let request = RelaySendRequest::Alert {
            token: push.token.clone(),
            kind,
            thread: thread.to_owned(),
            pairing,
            sealed,
            channel,
        };
        let outcome = self.send(session, request).await;
        if outcome == PushOutcome::Gone
            // The phone may have registered a new token since; that one stays.
            && self.0.registry.clear_device_push(&device.device_id, Some(&push.token)).await.unwrap_or(false)
        {
            self.revoke_device(&device.device_id);
        }
        outcome
    }

    /// `notify(event)`: once per dedupe key, to every phone that may hear it and wants to.
    pub async fn notify(&self, event: PushEvent) {
        self.notify_except(&event, None).await;
    }

    async fn notify_except(&self, event: &PushEvent, skip: Option<&HashSet<String>>) {
        let session = self.session();
        if session.is_cancelled() || !self.claim(&event.dedupe_key) {
            return;
        }
        let Ok(devices) = self.0.registry.list_push_devices().await else { return };
        let wants = |device: &&PushDevice| {
            skip.is_none_or(|told| !told.contains(&device.device_id))
                && device.capabilities.contains(&Capability::PushAlerts)
                && event.required_grants.iter().all(|grant| has(device, grant))
                && event.preference.is_on(&device.push.registration.preferences)
        };
        join_all(devices.iter().filter(wants).map(|device| {
            let text = device.push.registration.preferences.show_message_text;
            let preview = if text { &event.preview } else { &event.redacted_preview };
            let alert = (event.kind, event.thread.as_str(), preview);
            self.send_alert(&session, device, alert, (event.category, event.time_sensitive))
        }))
        .await;
    }

    fn claim(&self, key: &str) -> bool {
        let mut memory = lock(&self.0.memory);
        if !memory.sent.insert(key.to_owned()) {
            return false;
        }
        memory.sent_order.push_back(key.to_owned());
        if memory.sent_order.len() > MAX_DEDUPE_KEYS
            && let Some(oldest) = memory.sent_order.pop_front()
        {
            memory.sent.remove(&oldest);
        }
        true
    }

    /// `sendTest(deviceId)`: whether the relay took it.
    pub async fn send_test(&self, device_id: &str) -> bool {
        let session = self.session();
        if session.is_cancelled() {
            return false;
        }
        let devices = self.0.registry.list_push_devices().await.unwrap_or_default();
        let Some(device) = devices
            .iter()
            .find(|device| device.device_id == device_id && device.capabilities.contains(&Capability::PushAlerts))
        else {
            return false;
        };
        let preview = PushPreview {
            title: "Aiden".to_owned(),
            body: "Test notification".to_owned(),
            deep_link: format!("aiden-otg://new-chat?instance={}", encode_safe_deep_link_id(&self.0.instance_id)),
            category: None,
            user_info: None,
        };
        self.send_alert(&session, device, (PushAlertKind::Test, "test", &preview), (None, true)).await
            == PushOutcome::Sent
    }

    /// `noteRunChange(summary, removed, lookup)`. Call it in the order the changes happen: the
    /// waiting prompts are read now, and each run's changes are handled one after another.
    pub fn note_run_change(
        &self,
        summary: &HostRunSummary,
        removed: bool,
        chats: Arc<dyn PushChats>,
        prompt: &dyn Fn(&str) -> Option<HostRunPendingPrompt>,
    ) -> BoxFut<'static, ()> {
        let session = self.session();
        if !self.is_on() {
            return Box::pin(async {});
        }
        let (service, summary) = (self.clone(), summary.clone());
        let waiting = summary.pending_approval_ids.iter().chain(&summary.pending_question_ids);
        let prompts: HashMap<String, HostRunPendingPrompt> =
            if removed { HashMap::new() } else { waiting.filter_map(|id| Some((id.clone(), prompt(id)?))).collect() };
        let (done, tail) = oneshot::channel::<()>();
        let (id, before) = {
            let mut memory = lock(&self.0.memory);
            memory.next_change += 1;
            let id = memory.next_change;
            (id, memory.tails.insert(summary.run_id.clone(), (id, tail)))
        };
        Box::pin(async move {
            if let Some((_, before)) = before {
                before.await.ok();
            }
            if !session.is_cancelled() {
                service.handle_change(&session, &summary, removed, chats.as_ref(), &prompts).await;
            }
            let mut memory = lock(&service.0.memory);
            if memory.tails.get(&summary.run_id).is_some_and(|(last, _)| *last == id) {
                memory.tails.remove(&summary.run_id);
            }
            drop(done);
        })
    }

    async fn handle_change(
        &self,
        session: &CancellationToken,
        summary: &HostRunSummary,
        removed: bool,
        chats: &dyn PushChats,
        prompts: &HashMap<String, HostRunPendingPrompt>,
    ) {
        let run_id = summary.run_id.as_str();
        let previous = {
            let mut memory = lock(&self.0.memory);
            if removed {
                memory.runs.remove(run_id);
                memory.live.retain(|live| live.run_id != run_id);
                return;
            }
            memory.runs.get(run_id).cloned()
        };
        let previous = previous.as_ref();
        if previous.is_some_and(|run| summary.last_sequence <= run.last_sequence) {
            return;
        }
        let events = |title: &str| {
            events_for_run_change(summary, previous, &self.0.instance_id, title, &|id| prompts.get(id).cloned())
        };
        let update = live_activity_update(summary, previous, (self.0.now)());
        let quiet = update.is_none() && events("").is_empty();
        // Most changes are progress nobody is told about; only the others need the chat.
        let title = if quiet { None } else { chats.visible_title(&summary.chat_id).await };
        if (!quiet && title.is_none()) || session.is_cancelled() {
            return;
        }
        lock(&self.0.memory).runs.insert(run_id.to_owned(), summary.clone());
        let told = match &update {
            Some(update) => self.update_live_activities(session, run_id, update).await,
            None => HashSet::new(),
        };
        for event in title.map(|title| events(&title)).unwrap_or_default() {
            // A phone whose Live Activity just ended was already told how the run ended.
            let ended = matches!(event.kind, PushAlertKind::Completed | PushAlertKind::Failed);
            self.notify_except(&event, ended.then_some(&told)).await;
        }
    }

    /// Tells every phone with a Live Activity for the run; returns who saw it end.
    async fn update_live_activities(
        &self,
        session: &CancellationToken,
        run_id: &str,
        update: &LiveActivityUpdate,
    ) -> HashSet<String> {
        let watching: Vec<(String, String)> = {
            let memory = lock(&self.0.memory);
            let of_run = memory.live.iter().filter(|live| live.run_id == run_id);
            of_run.map(|live| (live.device_id.clone(), live.token.clone())).collect()
        };
        if watching.is_empty() {
            return HashSet::new();
        }
        let devices = self.0.registry.list_push_devices().await.unwrap_or_default();
        let sends = watching.iter().filter_map(|(device_id, token)| {
            let device = devices.iter().find(|device| {
                device.device_id == *device_id
                    && device.push.registration.platform == PushPlatform::Ios
                    && ["push:alerts", "chat:read", "runs:observe"].iter().all(|grant| has(device, grant))
            })?;
            let wants = &device.push.registration.preferences;
            let mut update = update.clone();
            update.alert_kind = update.alert_kind.filter(|kind| match kind {
                PushAlertKind::Completed => wants.response_ready,
                _ => wants.run_failed,
            });
            let request =
                RelaySendRequest::LiveActivity { token: token.clone(), environment: environment(&device.push), update };
            Some(async move { (device_id, token, self.send(session, request).await) })
        });
        let outcomes = join_all(sends).await;
        let mut memory = lock(&self.0.memory);
        let mut told = HashSet::new();
        for (device_id, token, outcome) in outcomes {
            if outcome == PushOutcome::Sent && update.end {
                told.insert(device_id.clone());
            } else if outcome == PushOutcome::Gone {
                memory
                    .live
                    .retain(|live| live.run_id != run_id || live.device_id != *device_id || live.token != *token);
            }
        }
        if update.end {
            memory.live.retain(|live| live.run_id != run_id);
        }
        told
    }

    /// `registerLiveActivity(deviceId, runId, token)`. A phone's oldest gives way past the limit.
    pub fn register_live_activity(&self, device_id: &str, run_id: &str, token: &str) {
        if self.session().is_cancelled() {
            return;
        }
        let live = &mut lock(&self.0.memory).live;
        if let Some(known) = live.iter_mut().find(|live| live.device_id == device_id && live.run_id == run_id) {
            token.clone_into(&mut known.token);
            return;
        }
        if live.iter().filter(|live| live.device_id == device_id).count() >= MAX_LIVE_ACTIVITIES_PER_DEVICE
            && let Some(oldest) = live.iter().position(|live| live.device_id == device_id)
        {
            live.remove(oldest);
        }
        live.push(LiveActivity { run_id: run_id.to_owned(), device_id: device_id.to_owned(), token: token.to_owned() });
    }

    /// `removeLiveActivity(deviceId, runId)`.
    pub fn remove_live_activity(&self, device_id: &str, run_id: &str) {
        lock(&self.0.memory).live.retain(|live| live.device_id != device_id || live.run_id != run_id);
    }

    /// `revokeDevice(deviceId)`: forgets a phone's Live Activities.
    pub fn revoke_device(&self, device_id: &str) {
        lock(&self.0.memory).live.retain(|live| live.device_id != device_id);
    }
}
