//! Connector watch service: discovery, revisioned CRUD, idempotent mutations, preview checks, Run
//! now and the background check (`main/services/bot-routine-events/connector-service.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_bots::routine_trigger::{BotRoutineTrigger, BotWatchSource};
use aiden_json::{Object, Value};
use aiden_schedule::connector_trigger::{ConnectorWatchItem, compare_imcp_watch};
use aiden_schedule::trigger::ConnectorWatchCondition;
use aiden_schedule::tz::validate_timezone;
use async_trait::async_trait;

use crate::connector_operation::{HostCheck, HostResult, plain_check};
use crate::connector_source_admission::BotConnectorSourceAdmission;
use crate::connector_text::{bounded_connector_text, connector_source_labels, connector_text_is_well_formed};
use crate::connector_types::{
    BotConnectorWatchBaseline, BotConnectorWatchBinding, BotConnectorWatchMutation, BotConnectorWatchPrivate,
    ComposioCalendarWatchBinding, ImcpMailWatchBinding, Refusals, bot_connector_watch_templates,
    connector_binding_matches_condition, limits, parse_connector_baseline, parse_connector_private,
};
use crate::connector_watch_composio::{
    ComposioCalendarCondition, ComposioCalendarItem, ComposioCalendarRead, ComposioCalendarReadPort,
    ComposioCalendarSource, read_composio_calendar_watch,
};
use crate::connector_watch_imcp::{ImcpWatchPort, ImcpWatchTool, ReadImcpWatchOptions, read_imcp_watch};
use crate::dispatcher::{BotRoutineEvent, BotRoutineEventOutcome, EventEmitPort, RunGrant};
use crate::runtime_scope::CheckFn;
use crate::store::{
    BotEventPublicationGuard, BotEventReceipt, BotEventRoutine, BotEventRoutineCreateInput, BotEventRoutineStore,
    BotWatchPending, BotWatchState,
};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoundedBounds, BoxFuture, KeyedSerial, copy_bounded, js_trim, sha256_hex};
use crate::watch_sources::{BotWatchCheck, BotWatchConnectorResult, BotWatchPublication};

pub use crate::connector_types::{
    BotConnectorWatchError, BotConnectorWatchList, BotConnectorWatchRemoval, BotConnectorWatchRunResult,
    BotConnectorWatchSourceChoice, BotConnectorWatchSourceList, BotConnectorWatchTestResult, BotConnectorWatchView,
    ConnectorWatchErrorCode as BotConnectorWatchErrorCode, ConnectorWatchErrorKind,
};

const DAY: i64 = 86_400_000;
const CHOICE_LIFETIME: i64 = 15 * 60_000;
const CHECK_LIMIT: Duration = Duration::from_secs(15);
/// Keeps accepted configurations below Remote's standard 1 MiB response limit, with space for the
/// bounded check and run metadata added after a config write.
const MAX_LIST_BYTES: usize = 900 * 1024;
const MAX_RESPONSE_BYTES: usize = 1_048_576;
const MAX_CHOICES: usize = 2_000;
const MAX_RECEIPTS: usize = 128;
const ABORTED: &str = "This operation was aborted";
const GONE: &str = "This connector watch no longer exists.";
const WRONG_SOURCE: &str = "Choose a source matching this watch template.";
const CALENDAR_WINDOW: &str = "Choose a Calendar window between fifteen minutes and one day.";
const TOO_MANY_CHANGES: &str = "This watch has too many recent changes. Try again tomorrow.";
const RUN_NOW_PAYLOAD: &str = "The person chose Run now for this connector watch.";

fn fail<T>(message: &str) -> HostResult<T> {
    Err(BotConnectorWatchError::invalid(message))
}

fn refuse<T>(code: BotConnectorWatchErrorCode, message: &str) -> HostResult<T> {
    Err(BotConnectorWatchError::new(code, message))
}

fn unavailable<T>(message: &str) -> HostResult<T> {
    Err(BotConnectorWatchError::unavailable(message))
}

fn gone() -> BotConnectorWatchError {
    BotConnectorWatchError::not_found(GONE)
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `digest`: SHA-256 of `JSON.stringify(value)`, so keys keep their order.
fn digest(value: &Value) -> String {
    sha256_hex(&aiden_json::to_string(value))
}

fn json(value: &impl serde::Serialize) -> HostResult<Value> {
    aiden_json::to_value(value).map_err(|error| error.to_string().into())
}

fn json_size(value: &impl serde::Serialize) -> HostResult<usize> {
    Ok(aiden_json::to_string(&json(value)?).len())
}

/// `connectorFields`: one bounded object with known fields only.
pub fn connector_fields(value: &Value, allowed: &[&str]) -> HostResult<Object> {
    match copy_bounded(value, BoundedBounds::new(200, 5, 256 * 1024)) {
        Some(Value::Object(fields)) if fields.keys().all(|key| allowed.contains(&key.as_str())) => Ok(fields),
        _ => fail("Invalid connector watch request."),
    }
}

fn string(value: Option<&Value>, maximum: usize) -> HostResult<String> {
    let usable = value.and_then(Value::as_js_string).filter(|text| {
        !js_trim(text.as_str()).is_empty()
            && text.utf16_len() <= maximum
            && !text.as_str().contains('\0')
            && connector_text_is_well_formed(text)
    });
    match usable {
        Some(text) => Ok(js_trim(text.as_str()).to_owned()),
        None => fail("A connector watch field is missing, too long or contains invalid text."),
    }
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => matches!(byte, b'1'..=b'8'),
            19 => matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `connectorId`.
pub fn connector_id(value: Option<&Value>) -> HostResult<String> {
    let id = string(value, 36)?;
    if !is_uuid(&id) {
        return fail("Invalid connector watch identity.");
    }
    Ok(id.to_ascii_lowercase())
}

fn condition(value: Option<&Value>) -> HostResult<ConnectorWatchCondition> {
    let allowed = ["kind", "sender", "subject", "unreadOnly", "lookAheadMinutes", "timezone"];
    let fields = connector_fields(value.unwrap_or(&Value::Null), &allowed)?;
    let has = |key: &str| fields.contains_key(key);
    let kind = fields.get("kind").and_then(Value::as_str);
    if kind == Some("calendar") {
        let minutes = fields
            .get("lookAheadMinutes")
            .and_then(Value::as_i64)
            .filter(|minutes| (limits::LOOK_AHEAD_MIN_MINUTES..=limits::LOOK_AHEAD_MAX_MINUTES).contains(minutes))
            .and_then(|minutes| u32::try_from(minutes).ok());
        let Some(look_ahead_minutes) = minutes.filter(|_| !has("sender") && !has("subject") && !has("unreadOnly"))
        else {
            return fail(CALENDAR_WINDOW);
        };
        let timezone = string(fields.get("timezone"), limits::TIMEZONE_CHARS)?;
        if validate_timezone(&timezone).is_err() {
            return fail("Choose a valid Calendar timezone.");
        }
        return Ok(ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone });
    }
    let unread_only = match fields.get("unreadOnly") {
        Some(Value::Bool(unread_only)) if kind == Some("email") && !has("lookAheadMinutes") && !has("timezone") => {
            *unread_only
        }
        _ => return fail("Choose a supported watch template."),
    };
    let filter = |key: &str| fields.get(key).map(|text| string(Some(text), limits::FILTER_CHARS)).transpose();
    Ok(ConnectorWatchCondition::Email { unread_only, sender: filter("sender")?, subject: filter("subject")? })
}

/// The condition with its keys in the order `condition` in TypeScript writes them, for [`digest`].
fn condition_value(condition: &ConnectorWatchCondition) -> Value {
    let mut value = Object::new();
    match condition {
        ConnectorWatchCondition::Email { unread_only, sender, subject } => {
            value.insert("kind", Value::from("email"));
            value.insert("unreadOnly", Value::Bool(*unread_only));
            for (key, text) in [("sender", sender), ("subject", subject)] {
                if let Some(text) = text {
                    value.insert(key, Value::from(text.clone()));
                }
            }
        }
        ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
            value.insert("kind", Value::from("calendar"));
            value.insert("lookAheadMinutes", Value::from(i64::from(*look_ahead_minutes)));
            value.insert("timezone", Value::from(timezone.clone()));
        }
    }
    Value::Object(value)
}

struct Config {
    name: String,
    prompt: String,
    condition: ConnectorWatchCondition,
    every_minutes: u32,
}

impl Config {
    fn read(fields: &Object) -> HostResult<Self> {
        let every_minutes = match fields.get("everyMinutes").and_then(Value::as_i64) {
            Some(15) => 15,
            Some(30) => 30,
            Some(60) => 60,
            _ => return fail("Choose a check interval of 15, 30 or 60 minutes."),
        };
        Ok(Self {
            name: string(fields.get("name"), limits::NAME_CHARS)?,
            prompt: string(fields.get("prompt"), limits::PROMPT_CHARS)?,
            condition: condition(fields.get("condition"))?,
            every_minutes,
        })
    }

    fn create_digest(&self, source_choice_id: &str) -> String {
        let mut value = Object::new();
        value.insert("name", Value::from(self.name.clone()));
        value.insert("prompt", Value::from(self.prompt.clone()));
        value.insert("condition", condition_value(&self.condition));
        value.insert("everyMinutes", Value::from(i64::from(self.every_minutes)));
        value.insert("sourceChoiceId", Value::from(source_choice_id));
        digest(&Value::Object(value))
    }

    fn check_interval(&self) -> i64 {
        i64::from(self.every_minutes) * 60_000
    }
}

/// `{ action, ...fields }`.
fn with_action(action: &str, fields: &Object) -> Value {
    let mut value = Object::new();
    value.insert("action", Value::from(action));
    for (key, field) in fields.iter() {
        value.insert(key.clone(), field.clone());
    }
    Value::Object(value)
}

/// The Bot a request names. An unknown one is refused by `knownBot`, as in TypeScript.
fn bot_id_of(input: &Value) -> String {
    input.get("botId").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn is_connector(routine: &BotEventRoutine) -> bool {
    matches!(routine.trigger, BotRoutineTrigger::Watch { source: BotWatchSource::Connector { .. }, .. })
}

fn private_of(routine: &BotEventRoutine) -> HostResult<&BotConnectorWatchPrivate> {
    routine.connector.as_ref().ok_or_else(gone)
}

fn template_id(binding: &BotConnectorWatchBinding) -> String {
    if binding.is_mail() { "mail_messages" } else { "calendar_upcoming" }.to_owned()
}

fn view(routine: &BotEventRoutine) -> HostResult<BotConnectorWatchView> {
    let private = private_of(routine)?;
    let BotRoutineTrigger::Watch { source: BotWatchSource::Connector { .. }, every_minutes, .. } = &routine.trigger
    else {
        return Err(gone());
    };
    if private.deleted_at.is_some() {
        return Err(gone());
    }
    let watch = routine.watch.as_ref();
    let last_result = watch.and_then(|watch| watch.last_result.as_deref());
    let state = match last_result {
        _ if !routine.enabled => "paused",
        Some("error") => "error",
        _ if watch.and_then(|watch| watch.connector_item_count) == Some(0) => "empty",
        Some("changed") => "changed",
        Some("no_change") => "unchanged",
        _ => "waiting",
    };
    let last_error = watch.and_then(|watch| watch.last_error.as_deref()).filter(|error| !error.is_empty());
    Ok(BotConnectorWatchView {
        id: routine.id.clone(),
        bot_id: routine.bot_id.clone(),
        revision: routine.updated_at.to_string(),
        name: routine.name.clone(),
        prompt: routine.prompt.clone(),
        template_id: template_id(&private.binding),
        condition: private.condition.clone(),
        every_minutes: *every_minutes,
        source: connector_source_labels(&private.binding.labels),
        enabled: routine.enabled,
        state: state.to_owned(),
        last_check_at: watch.and_then(|watch| watch.last_check_at),
        next_check_at: watch.and_then(|watch| watch.next_check_at),
        last_run_at: routine.last_run_at,
        last_error: last_error.map(|error| bounded_connector_text(error, limits::ERROR_CHARS)),
    })
}

/// `revision`: the edit was made against what is saved now.
fn check_revision(routine: &BotEventRoutine, expected: Option<&Value>) -> HostResult<()> {
    let current = routine.updated_at.to_string();
    if expected.and_then(Value::as_str) == Some(current.as_str()) {
        return Ok(());
    }
    let mut details = Object::new();
    details.insert("currentRevision", Value::from(current));
    if routine.connector.as_ref().is_none_or(|private| private.deleted_at.is_none()) {
        details.insert("current", json(&view(routine)?)?);
    }
    Err(BotConnectorWatchError::new(
        BotConnectorWatchErrorCode::RevisionConflict,
        "This connector watch changed. Refresh before editing it.",
    )
    .with_details(Value::Object(details)))
}

fn checked_private(state: BotConnectorWatchPrivate) -> HostResult<BotConnectorWatchPrivate> {
    if parse_connector_private(&json(&state)?).is_none() {
        return refuse(
            BotConnectorWatchErrorCode::IdempotencyCapacity,
            "This watch has too much recent change history. Try again tomorrow.",
        );
    }
    Ok(state)
}

/// Held and running events keep following a watch whose source and prompt stayed the same.
fn carry_revision(routine: &mut BotEventRoutine, from: i64, to: i64) {
    if let Some(held) = routine.held.as_mut().filter(|held| held.watch_revision == Some(from)) {
        held.watch_revision = Some(to);
    }
    if let Some(running) = &mut routine.running {
        running.retain(|event: &BotEventReceipt| event.watch_revision == Some(from));
        for event in running {
            event.watch_revision = Some(to);
        }
    }
}

/// Discovery output from `ports.discover`.
pub struct ConnectorDiscoveryOutput {
    pub bindings: Vec<BotConnectorWatchBinding>,
    pub unavailable_reasons: Vec<String>,
}

/// `BotConnectorWatchDiscoveryLifetime`.
#[derive(Clone)]
pub struct BotConnectorWatchDiscoveryLifetime {
    pub signal: AbortSignal,
    pub assert_current: Arc<dyn Fn() -> BoxFuture<'static, HostResult<()>> + Send + Sync>,
}

/// What one bounded read of a source found.
pub struct ConnectorWatchReading {
    pub baseline: BotConnectorWatchBaseline,
    pub items: Vec<ConnectorWatchItem>,
    pub changes: Vec<ConnectorWatchChangeSummary>,
}

pub struct ConnectorWatchChangeSummary {
    pub kind: String,
    pub title: String,
}

/// Work on an admitted read port.
pub type PortAction<P, T> = Box<dyn FnOnce(Arc<P>) -> BoxFuture<'static, Result<T, String>> + Send>;

type BotCheck = Arc<dyn Fn(String) -> BoxFuture<'static, HostResult<bool>> + Send + Sync>;
type Availability = Arc<dyn Fn() -> bool + Send + Sync>;
type WithPort<P, B, T> =
    Arc<dyn Fn(String, B, AbortSignal, PortAction<P, T>) -> BoxFuture<'static, HostResult<T>> + Send + Sync>;
type ReleaseSource = Arc<dyn Fn() + Send + Sync>;

/// Ports for [`create_bot_connector_watch_service`].
pub struct BotConnectorWatchServicePorts {
    pub store: BotEventRoutineStore,
    pub supported: Availability,
    pub mail_available: Option<Availability>,
    pub calendar_available: Option<Availability>,
    pub known_bot: BotCheck,
    pub discover: Arc<
        dyn Fn(String, AbortSignal, CheckFn) -> BoxFuture<'static, HostResult<ConnectorDiscoveryOutput>> + Send + Sync,
    >,
    pub with_port: WithPort<dyn ImcpWatchPort, ImcpMailWatchBinding, Vec<ConnectorWatchItem>>,
    pub with_calendar_port:
        Option<WithPort<dyn ComposioCalendarReadPort, ComposioCalendarWatchBinding, ConnectorWatchReading>>,
    pub authorize: Arc<
        dyn Fn(
                String,
                BotConnectorWatchBinding,
                Option<AbortSignal>,
            ) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>>
            + Send
            + Sync,
    >,
    pub dispatcher: Arc<dyn EventEmitPort>,
    pub changed: Arc<dyn Fn(String) + Send + Sync>,
    pub is_paused: BotCheck,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub retain_source: Option<Arc<dyn Fn(&BotConnectorWatchBinding) -> Option<ReleaseSource> + Send + Sync>>,
    /// Runs one change while the Bot itself can't be changed or removed.
    pub with_bot_mutation:
        Option<Arc<dyn Fn(String, BoxFuture<'static, ()>) -> BoxFuture<'static, HostResult<()>> + Send + Sync>>,
}

struct Choice {
    bot_id: String,
    at: i64,
    binding: BotConnectorWatchBinding,
}

struct ActiveRead {
    bot_id: String,
    id: Option<String>,
    controller: AbortSignal,
}

struct ServiceState {
    ports: BotConnectorWatchServicePorts,
    serial: KeyedSerial,
    choices: Mutex<HashMap<String, Choice>>,
    active: Mutex<HashMap<u64, ActiveRead>>,
    next_read: AtomicU64,
    suspended: AtomicBool,
    retained_sources: Mutex<HashMap<String, ReleaseSource>>,
}

/// One read's own controller, and the fence each of its steps passes.
#[derive(Clone)]
struct ReadFence {
    service: BotConnectorWatchService,
    bot_id: String,
    controller: AbortSignal,
    signal: AbortSignal,
    refusals: Refusals,
}

impl ReadFence {
    /// `assertActive`.
    async fn check(&self) -> HostResult<()> {
        self.signal.check()?;
        if self.service.suspended() || (self.service.0.ports.is_paused)(self.bot_id.clone()).await? {
            self.controller.abort(ABORTED);
            return Err(BotConnectorWatchError::interrupted());
        }
        self.signal.check()?;
        Ok(())
    }

    /// One step of a port between two checks.
    async fn around<T>(
        &self,
        call_signal: &AbortSignal,
        step: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.check().await.map_err(|error| self.refusals.text(error))?;
        call_signal.check()?;
        let done = step.await?;
        self.check().await.map_err(|error| self.refusals.text(error))?;
        Ok(done)
    }
}

/// A read port that stops as soon as the Bot, the watch or the computer pauses.
struct FencedPort<P: ?Sized> {
    port: Arc<P>,
    fence: ReadFence,
}

#[async_trait]
impl ImcpWatchPort for FencedPort<dyn ImcpWatchPort> {
    async fn assert_eligible(&self, tool: ImcpWatchTool, signal: &AbortSignal) -> Result<(), String> {
        self.fence.around(signal, self.port.assert_eligible(tool, signal)).await
    }

    async fn call(&self, tool: ImcpWatchTool, args: Value, signal: &AbortSignal) -> Result<Value, String> {
        self.fence.around(signal, self.port.call(tool, args, signal)).await
    }
}

#[async_trait]
impl ComposioCalendarReadPort for FencedPort<dyn ComposioCalendarReadPort> {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
        self.fence.around(signal, self.port.assert_current(read, signal)).await
    }

    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
        self.fence.around(signal, self.port.read(read, signal)).await
    }
}

/// `publicationGuard`: the grant still stands while the store publishes.
fn publication_guard(grant: &BotConnectorSourceAdmission) -> BotEventPublicationGuard {
    let (current, before) = (grant.clone(), grant.clone());
    BotEventPublicationGuard {
        assert_current: Arc::new(move || current.assert_current()),
        before_publish: Some(Arc::new(move || {
            let grant = before.clone();
            Box::pin(async move {
                grant.revalidate_before_effect().await?;
                grant.signal.check()
            })
        })),
    }
}

/// One identified change to a saved watch.
struct Change {
    bot_id: String,
    id: String,
    mutation_id: String,
    digest: String,
    expected_revision: Option<Value>,
    is_update: bool,
}

impl Change {
    fn read(bot_id: &str, action: &str, fields: &Object) -> HostResult<Self> {
        Ok(Self {
            bot_id: bot_id.to_owned(),
            id: connector_id(fields.get("id"))?,
            mutation_id: connector_id(fields.get("mutationId"))?,
            digest: digest(&with_action(action, fields)),
            expected_revision: fields.get("expectedRevision").cloned(),
            is_update: action == "update",
        })
    }

    fn already_made(&self, routine: &BotEventRoutine) -> HostResult<bool> {
        Ok(private_of(routine)?.mutations.iter().any(|receipt| receipt.id == self.mutation_id))
    }
}

/// `BotConnectorWatchService`.
#[derive(Clone)]
pub struct BotConnectorWatchService(Arc<ServiceState>);

/// `createBotConnectorWatchService`.
pub fn create_bot_connector_watch_service(ports: BotConnectorWatchServicePorts) -> BotConnectorWatchService {
    BotConnectorWatchService(Arc::new(ServiceState {
        ports,
        serial: KeyedSerial::new(),
        choices: Mutex::default(),
        active: Mutex::default(),
        next_read: AtomicU64::new(0),
        suspended: AtomicBool::new(false),
        retained_sources: Mutex::default(),
    }))
}

impl BotConnectorWatchService {
    fn now(&self) -> i64 {
        (self.0.ports.now)()
    }

    fn suspended(&self) -> bool {
        self.0.suspended.load(Ordering::SeqCst)
    }

    fn changed(&self, bot_id: &str) {
        (self.0.ports.changed)(bot_id.to_owned());
    }

    fn calendar_available(&self) -> bool {
        self.0.ports.calendar_available.as_ref().is_some_and(|available| available())
    }

    /// `serial`: one change per Bot at a time, inside the Bot's own mutation.
    async fn serial<T: Send + 'static>(
        &self,
        bot_id: &str,
        operation: impl Future<Output = HostResult<T>> + Send + 'static,
    ) -> HostResult<T> {
        let within = async {
            let Some(with_bot_mutation) = &self.0.ports.with_bot_mutation else { return operation.await };
            let outcome = Arc::new(Mutex::new(None));
            let done = outcome.clone();
            let run = Box::pin(async move {
                let result = operation.await;
                *locked(&done) = Some(result);
            });
            with_bot_mutation(bot_id.to_owned(), run).await?;
            let result = locked(&outcome).take();
            result.unwrap_or_else(|| unavailable("This Bot's change did not run. Try again."))
        };
        self.0.serial.run(bot_id, within).await
    }

    /// Aborts the matching reads, outside the lock their own cleanup takes.
    fn abort_reads(&self, matches: impl Fn(&ActiveRead) -> bool) {
        let controllers: Vec<_> =
            locked(&self.0.active).values().filter(|read| matches(read)).map(|read| read.controller.clone()).collect();
        for controller in controllers {
            controller.abort(ABORTED);
        }
    }

    fn cancel_watch(&self, bot_id: &str, id: &str) {
        self.abort_reads(|read| read.bot_id == bot_id && read.id.as_deref() == Some(id));
    }

    /// Registers one read until the returned guard drops.
    fn start_read(
        &self,
        bot_id: &str,
        id: Option<&str>,
        signal: Option<&AbortSignal>,
    ) -> (ReadFence, Defer<impl FnOnce() + use<>>) {
        let controller = AbortSignal::new();
        let key = self.0.next_read.fetch_add(1, Ordering::SeqCst);
        let read = ActiveRead { bot_id: bot_id.to_owned(), id: id.map(str::to_owned), controller: controller.clone() };
        locked(&self.0.active).insert(key, read);
        let state = self.0.clone();
        let registered = Defer::new(move || {
            locked(&state.active).remove(&key);
        });
        let signal = match signal {
            Some(signal) => AbortSignal::any(&[signal.clone(), controller.clone()]),
            None => controller.clone(),
        };
        let fence = ReadFence {
            service: self.clone(),
            bot_id: bot_id.to_owned(),
            controller,
            signal,
            refusals: Refusals::default(),
        };
        (fence, registered)
    }

    fn projection(&self, routines: &[BotEventRoutine]) -> HostResult<BotConnectorWatchList> {
        let supported = (self.0.ports.supported)();
        let mail_unavailable = self.0.ports.mail_available.as_ref().is_some_and(|available| !available());
        let mut templates = bot_connector_watch_templates();
        for template in &mut templates {
            if template.kind == "calendar" && self.calendar_available() {
                template.available = true;
                template.unavailable_reason = None;
            } else if template.kind == "email" && mail_unavailable {
                template.available = false;
                template.unavailable_reason = Some("Local Mail watches require the owning Mac and iMCP.".to_owned());
            }
        }
        let deleted =
            |routine: &BotEventRoutine| routine.connector.as_ref().is_some_and(|private| private.deleted_at.is_some());
        Ok(BotConnectorWatchList {
            supported,
            unavailable_reason: (!supported)
                .then(|| "Connector watches are not available on this computer.".to_owned()),
            templates,
            watches: routines
                .iter()
                .filter(|routine| is_connector(routine) && !deleted(routine))
                .map(view)
                .collect::<HostResult<_>>()?,
        })
    }

    fn within_list_budget(&self, routines: &[BotEventRoutine]) -> HostResult<()> {
        if json_size(&self.projection(routines)?)? > MAX_LIST_BYTES {
            return fail(
                "These watches have too much saved text. Shorten the instructions or remove a watch before adding more.",
            );
        }
        Ok(())
    }

    async fn known(&self, bot_id: &str) -> HostResult<()> {
        if !(self.0.ports.known_bot)(bot_id.to_owned()).await? {
            return Err(BotConnectorWatchError::not_found("This Bot no longer exists."));
        }
        Ok(())
    }

    /// `bot`: the Bot exists and this computer runs its watches.
    async fn bot(&self, bot_id: &str) -> HostResult<()> {
        self.known(bot_id).await?;
        if !(self.0.ports.supported)() {
            return unavailable("Connector watches need the computer that runs this Bot.");
        }
        Ok(())
    }

    async fn current(&self, bot_id: &str, id: &str) -> HostResult<BotEventRoutine> {
        self.bot(bot_id).await?;
        let routines = self.0.ports.store.list(bot_id).await?;
        let found = routines.into_iter().find(|routine| routine.id == id && is_connector(routine));
        found.filter(|routine| routine.connector.is_some()).ok_or_else(gone)
    }

    fn choice(&self, bot_id: &str, id: Option<&Value>) -> HostResult<BotConnectorWatchBinding> {
        let (id, now) = (connector_id(id)?, self.now());
        let choices = locked(&self.0.choices);
        match choices.get(&id).filter(|found| found.bot_id == bot_id && now - found.at <= CHOICE_LIFETIME) {
            Some(found) => Ok(found.binding.clone()),
            None => unavailable("The source choice expired. Check connected sources again."),
        }
    }

    /// `receipts` with room for one more: the changes of the last day.
    fn receipts(&self, private: &BotConnectorWatchPrivate) -> HostResult<Vec<BotConnectorWatchMutation>> {
        let since = self.now() - DAY;
        let retained: Vec<_> = private.mutations.iter().filter(|receipt| receipt.at >= since).cloned().collect();
        if retained.len() >= MAX_RECEIPTS {
            return refuse(BotConnectorWatchErrorCode::IdempotencyCapacity, TOO_MANY_CHANGES);
        }
        Ok(retained)
    }

    async fn authorize_source(
        &self,
        bot_id: &str,
        binding: &BotConnectorWatchBinding,
        signal: Option<AbortSignal>,
    ) -> HostResult<BotConnectorSourceAdmission> {
        (self.0.ports.authorize)(bot_id.to_owned(), binding.clone(), signal).await
    }

    /// One atomic store change whose refusals keep their code.
    async fn transact<T: Send + 'static>(
        &self,
        bot_id: &str,
        id: &str,
        grant: Option<&BotConnectorSourceAdmission>,
        change: impl FnOnce(BotEventRoutine, Vec<BotEventRoutine>) -> HostResult<(Option<BotEventRoutine>, T)>
        + Send
        + 'static,
    ) -> HostResult<T> {
        let refusals = grant.map_or_else(Refusals::default, |grant| grant.refusals.clone());
        let guard = grant.map(publication_guard);
        let kept = refusals.clone();
        let run = move |routine: BotEventRoutine,
                        routines: Vec<BotEventRoutine>|
              -> BoxFuture<'static, Result<(Option<BotEventRoutine>, T), String>> {
            let changed = change(routine, routines).map_err(|error| kept.text(error));
            Box::pin(std::future::ready(changed))
        };
        let result = self.0.ports.store.mutate(bot_id, id, run, guard.as_ref()).await;
        result.map_err(|error| refusals.restore(error.into()))?.ok_or_else(gone)
    }

    async fn mutate(
        &self,
        change: Change,
        update: impl FnOnce(BotEventRoutine) -> HostResult<BotEventRoutine> + Send + 'static,
        grant: Option<&BotConnectorSourceAdmission>,
    ) -> HostResult<BotConnectorWatchView> {
        self.bot(&change.bot_id).await?;
        let (bot_id, id) = (change.bot_id.clone(), change.id.clone());
        let service = self.clone();
        let result = self
            .transact(&bot_id, &id, grant, move |routine, routines| {
                if !is_connector(&routine) {
                    return Err(gone());
                }
                let private = private_of(&routine)?;
                if let Some(replay) = private.mutations.iter().find(|receipt| receipt.id == change.mutation_id) {
                    if replay.digest != change.digest {
                        return refuse(
                            BotConnectorWatchErrorCode::IdempotencyConflict,
                            "This action identity was already used for a different change.",
                        );
                    }
                    return Ok((None, replay.result.clone()));
                }
                check_revision(&routine, change.expected_revision.as_ref())?;
                view(&routine)?;
                let mut mutations = service.receipts(private)?;
                let mut next = update(routine)?;
                let result = json(&view(&next)?)?;
                if change.is_update {
                    let replaced = |row: BotEventRoutine| if row.id == next.id { next.clone() } else { row };
                    service.within_list_budget(&routines.into_iter().map(replaced).collect::<Vec<_>>())?;
                }
                mutations.push(BotConnectorWatchMutation {
                    id: change.mutation_id,
                    digest: change.digest,
                    at: service.now(),
                    result: result.clone(),
                });
                let private = next.connector.take().ok_or_else(gone)?;
                next.connector = Some(checked_private(BotConnectorWatchPrivate { mutations, ..private })?);
                Ok((Some(next), result))
            })
            .await?;
        self.cancel_watch(&bot_id, &id);
        self.changed(&bot_id);
        aiden_json::from_value(result).map_err(|error| error.to_string().into())
    }

    async fn read(
        &self,
        bot_id: &str,
        binding: &BotConnectorWatchBinding,
        selected: &ConnectorWatchCondition,
        previous: Option<&BotWatchState>,
        signal: &AbortSignal,
        id: Option<&str>,
    ) -> HostResult<ConnectorWatchReading> {
        if !connector_binding_matches_condition(binding, selected) {
            return fail(WRONG_SOURCE);
        }
        if binding.is_calendar() && (!self.calendar_available() || self.0.ports.with_calendar_port.is_none()) {
            return unavailable(
                "Calendar watches need the verified read transport on the computer that runs this Bot.",
            );
        }
        let (fence, _registered) = self.start_read(bot_id, id, Some(signal));
        let previous = previous.and_then(|watch| watch.connector_baseline.as_ref());
        let read = async {
            fence.check().await?;
            match selected {
                ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                    let condition = ComposioCalendarCondition {
                        look_ahead_minutes: i64::from(*look_ahead_minutes),
                        timezone: timezone.clone(),
                    };
                    self.read_calendar(&fence, binding, condition, previous).await
                }
                ConnectorWatchCondition::Email { .. } => self.read_mail(&fence, binding, selected, previous).await,
            }
        };
        read.await.map_err(|error| {
            if fence.controller.is_aborted() {
                BotConnectorWatchError::interrupted()
            } else {
                fence.refusals.restore(error)
            }
        })
    }

    async fn read_calendar(
        &self,
        fence: &ReadFence,
        binding: &BotConnectorWatchBinding,
        condition: ComposioCalendarCondition,
        previous: Option<&BotConnectorWatchBaseline>,
    ) -> HostResult<ConnectorWatchReading> {
        let (Some(with_port), Some(account_id), Some(calendar_id), Some(contract)) =
            (&self.0.ports.with_calendar_port, &binding.account_id, &binding.calendar_id, &binding.contract)
        else {
            return fail(WRONG_SOURCE);
        };
        let baseline = match saved_baseline(previous, binding)? {
            Some(BotConnectorWatchBaseline::Calendar(baseline)) => Some(baseline),
            Some(_) => return unavailable("This Calendar watch has invalid saved history."),
            None => None,
        };
        let source = ComposioCalendarSource {
            account_id: account_id.clone(),
            calendar_id: calendar_id.clone(),
            labels: binding.labels.clone(),
        };
        let exact = ComposioCalendarWatchBinding {
            adapter: binding.adapter.clone(),
            server_id: binding.server_id.clone(),
            connection: binding.connection.clone(),
            tools: binding.tools.clone(),
            labels: binding.labels.clone(),
            account_id: account_id.clone(),
            calendar_id: calendar_id.clone(),
            contract: contract.clone(),
        };
        let held = fence.clone();
        let action: PortAction<dyn ComposioCalendarReadPort, ConnectorWatchReading> = Box::new(move |port| {
            Box::pin(async move {
                let (now, signal) = (held.service.now(), held.signal.clone());
                let port = FencedPort { port, fence: held };
                let read =
                    read_composio_calendar_watch(&source, &condition, baseline.as_ref(), &port, now, &signal, None)
                        .await?;
                let changes = read.changes.into_iter();
                Ok(ConnectorWatchReading {
                    items: read.items.iter().map(ComposioCalendarItem::as_watch_item).collect(),
                    baseline: BotConnectorWatchBaseline::Calendar(read.baseline),
                    changes: changes
                        .map(|change| ConnectorWatchChangeSummary { kind: change.kind, title: change.item.title })
                        .collect(),
                })
            })
        });
        with_port(fence.bot_id.clone(), exact, fence.signal.clone(), action).await
    }

    async fn read_mail(
        &self,
        fence: &ReadFence,
        binding: &BotConnectorWatchBinding,
        selected: &ConnectorWatchCondition,
        previous: Option<&BotConnectorWatchBaseline>,
    ) -> HostResult<ConnectorWatchReading> {
        let (Some(mailbox), Some(account), Value::Object(mut query)) =
            (&binding.mailbox, &binding.account, condition_value(selected))
        else {
            return fail(WRONG_SOURCE);
        };
        query.insert("mailbox", Value::from(mailbox.clone()));
        query.insert("account", Value::from(account.clone()));
        let exact = ImcpMailWatchBinding {
            adapter: binding.adapter.clone(),
            server_id: binding.server_id.clone(),
            connection: binding.connection.clone(),
            tools: binding.tools.clone(),
            labels: binding.labels.clone(),
            mailbox: mailbox.clone(),
            account: account.clone(),
        };
        let held = fence.clone();
        let action: PortAction<dyn ImcpWatchPort, Vec<ConnectorWatchItem>> = Box::new(move |port| {
            Box::pin(async move {
                let (now, signal) = (held.service.now(), held.signal.clone());
                let port = FencedPort { port, fence: held };
                read_imcp_watch(&Value::Object(query), &port, now, &signal, &ReadImcpWatchOptions::default()).await
            })
        });
        let items = (self.0.ports.with_port)(fence.bot_id.clone(), exact, fence.signal.clone(), action).await?;
        fence.check().await?;
        let before = match saved_baseline(previous, binding)? {
            Some(BotConnectorWatchBaseline::Email(before)) => Some(before),
            _ => None,
        };
        let (baseline, changes) =
            compare_imcp_watch("email", before.as_ref(), &items, self.now()).map_err(|error| error.0)?;
        Ok(ConnectorWatchReading {
            baseline: BotConnectorWatchBaseline::Email(baseline),
            items,
            changes: changes
                .into_iter()
                .map(|change| ConnectorWatchChangeSummary { kind: change.kind, title: change.item.title })
                .collect(),
        })
    }

    /// `list`.
    pub async fn list(&self, bot_id: &str) -> HostResult<BotConnectorWatchList> {
        self.known(bot_id).await?;
        let result = self.projection(&self.0.ports.store.list(bot_id).await?)?;
        if json_size(&result)? > MAX_RESPONSE_BYTES {
            return unavailable(
                "Saved watch data exceeds this computer's limit. Restore the last valid backup or contact support.",
            );
        }
        Ok(result)
    }

    /// `discoverSources`.
    pub async fn discover_sources(
        &self,
        bot_id: &str,
        lifetime: Option<BotConnectorWatchDiscoveryLifetime>,
    ) -> HostResult<BotConnectorWatchSourceList> {
        self.bot(bot_id).await?;
        let (fence, _registered) = self.start_read(bot_id, None, lifetime.as_ref().map(|lifetime| &lifetime.signal));
        let check: HostCheck = {
            let fence = fence.clone();
            Arc::new(move || {
                let (fence, lifetime) = (fence.clone(), lifetime.clone());
                Box::pin(async move {
                    fence.check().await?;
                    if let Some(lifetime) = lifetime {
                        (lifetime.assert_current)().await?;
                    }
                    fence.signal.check()?;
                    Ok(())
                })
            })
        };
        let found = async {
            check().await?;
            let active = plain_check(&check, &fence.refusals);
            let discovered = (self.0.ports.discover)(bot_id.to_owned(), fence.signal.clone(), active).await?;
            check().await?;
            self.publish_choices(bot_id, discovered)
        };
        found.await.map_err(|error| {
            if fence.signal.is_aborted() {
                BotConnectorWatchError::interrupted()
            } else {
                fence.refusals.restore(error)
            }
        })
    }

    /// Publishes only a fully bounded discovery. A refusal keeps the earlier unexpired options and
    /// uses none of the shared capacity.
    fn publish_choices(
        &self,
        bot_id: &str,
        discovered: ConnectorDiscoveryOutput,
    ) -> HostResult<BotConnectorWatchSourceList> {
        let ConnectorDiscoveryOutput { mut bindings, unavailable_reasons } = discovered;
        if bindings.len() > limits::SOURCES {
            return unavailable("Too many sources. Narrow the connected account selection.");
        }
        let now = self.now();
        let mut choices = locked(&self.0.choices);
        let keeps = |choice: &Choice| choice.bot_id != bot_id && now - choice.at <= CHOICE_LIFETIME;
        if choices.values().filter(|choice| keeps(choice)).count() + bindings.len() > MAX_CHOICES {
            return unavailable("Too many recent source choices. Try again in fifteen minutes.");
        }
        let offered = |binding: &mut BotConnectorWatchBinding| {
            binding.labels = connector_source_labels(&binding.labels);
            BotConnectorWatchSourceChoice {
                id: uuid::Uuid::new_v4().to_string(),
                template_id: template_id(binding),
                provider_label: binding.labels.provider_label.clone(),
                account_label: binding.labels.account_label.clone(),
                resource_label: binding.labels.resource_label.clone(),
                available: true,
                unavailable_reason: None,
            }
        };
        let response = BotConnectorWatchSourceList {
            choices: bindings.iter_mut().map(offered).collect(),
            unavailable_reasons: unavailable_reasons
                .iter()
                .take(16)
                .map(|reason| bounded_connector_text(reason, limits::ERROR_CHARS))
                .collect(),
        };
        if json_size(&response)? > MAX_LIST_BYTES {
            return unavailable(
                "Source labels are too large to show together. Narrow the connected account selection and check again.",
            );
        }
        choices.retain(|_, choice| keeps(choice));
        for (source, binding) in response.choices.iter().zip(bindings) {
            choices.insert(source.id.clone(), Choice { bot_id: bot_id.to_owned(), at: now, binding });
        }
        Ok(response)
    }

    /// `create`.
    pub async fn create(&self, input: Value) -> HostResult<BotConnectorWatchView> {
        let (service, bot_id) = (self.clone(), bot_id_of(&input));
        self.serial(&bot_id.clone(), async move { service.create_now(&bot_id, &input).await }).await
    }

    async fn create_now(&self, bot_id: &str, input: &Value) -> HostResult<BotConnectorWatchView> {
        self.bot(bot_id).await?;
        let allowed = ["botId", "sourceChoiceId", "mutationId", "name", "prompt", "condition", "everyMinutes"];
        let fields = connector_fields(input, &allowed)?;
        let clean = Config::read(&fields)?;
        let id = connector_id(fields.get("mutationId"))?;
        let create_digest = clean.create_digest(&connector_id(fields.get("sourceChoiceId"))?);
        let saved = self.0.ports.store.list(bot_id).await?;
        if let Some(old) = saved.iter().find(|routine| routine.id == id) {
            if old.connector.as_ref().is_none_or(|private| private.create_digest != create_digest) {
                return refuse(
                    BotConnectorWatchErrorCode::IdempotencyConflict,
                    "This create identity was already used.",
                );
            }
            return view(old);
        }
        let binding = self.choice(bot_id, fields.get("sourceChoiceId"))?;
        if !connector_binding_matches_condition(&binding, &clean.condition) {
            return fail(WRONG_SOURCE);
        }
        let grant = self.authorize_source(bot_id, &binding, None).await?;
        let _release = release_after(&grant);
        grant.signal.check()?;
        let connector = checked_private(BotConnectorWatchPrivate {
            binding,
            condition: clean.condition,
            create_digest,
            mutations: Vec::new(),
            deleted_at: None,
        })?;
        let trigger = serde_json::json!({
            "kind": "watch",
            "source": { "type": "connector", "watchId": id },
            "everyMinutes": clean.every_minutes,
        });
        let within_budget = |routines: &[BotEventRoutine]| {
            self.within_list_budget(routines).map_err(|error| grant.refusals.text(error))
        };
        let routine = BotEventRoutineCreateInput {
            id: Some(id),
            name: clean.name,
            prompt: clean.prompt,
            trigger,
            enabled: None,
            connector: Some(connector),
            source_proposal_id: None,
        };
        let guard = publication_guard(&grant);
        let created = self.0.ports.store.create(bot_id, routine, Some(&within_budget), Some(&guard)).await;
        let created = created.map_err(|error| grant.refusals.restore(error.into()))?;
        grant.signal.check()?;
        self.changed(bot_id);
        view(&created.routine)
    }

    /// `update`.
    pub async fn update(&self, input: Value) -> HostResult<BotConnectorWatchView> {
        let (service, bot_id) = (self.clone(), bot_id_of(&input));
        self.serial(&bot_id.clone(), async move { service.update_now(&bot_id, &input).await }).await
    }

    async fn update_now(&self, bot_id: &str, input: &Value) -> HostResult<BotConnectorWatchView> {
        let allowed = [
            "botId",
            "id",
            "expectedRevision",
            "mutationId",
            "sourceChoiceId",
            "name",
            "prompt",
            "condition",
            "everyMinutes",
        ];
        let fields = connector_fields(input, &allowed)?;
        let clean = Config::read(&fields)?;
        let old = self.current(bot_id, &connector_id(fields.get("id"))?).await?;
        let change = Change::read(bot_id, "update", &fields)?;
        if change.already_made(&old)? {
            return self.mutate(change, Ok, None).await;
        }
        let binding = match fields.get("sourceChoiceId") {
            None => private_of(&old)?.binding.clone(),
            id => self.choice(bot_id, id)?,
        };
        if !connector_binding_matches_condition(&binding, &clean.condition) {
            return fail(WRONG_SOURCE);
        }
        let grant = self.authorize_source(bot_id, &binding, None).await?;
        let _release = release_after(&grant);
        let now = self.0.ports.now.clone();
        self.mutate(change, move |row| updated(row, clean, binding, now()), Some(&grant)).await
    }

    /// `setEnabled`.
    pub async fn set_enabled(&self, input: Value) -> HostResult<BotConnectorWatchView> {
        let (service, bot_id) = (self.clone(), bot_id_of(&input));
        self.serial(&bot_id.clone(), async move { service.set_enabled_now(&bot_id, &input).await }).await
    }

    async fn set_enabled_now(&self, bot_id: &str, input: &Value) -> HostResult<BotConnectorWatchView> {
        let fields = connector_fields(input, &["botId", "id", "expectedRevision", "mutationId", "enabled"])?;
        let Some(Value::Bool(enabled)) = fields.get("enabled").cloned() else {
            return fail("Choose whether this watch is on.");
        };
        let row = self.current(bot_id, &connector_id(fields.get("id"))?).await?;
        let change = Change::read(bot_id, "enabled", &fields)?;
        if change.already_made(&row)? {
            return self.mutate(change, Ok, None).await;
        }
        let grant = match enabled {
            true => Some(self.authorize_source(bot_id, &private_of(&row)?.binding, None).await?),
            false => None,
        };
        let _release = grant.as_ref().map(release_after);
        let now = self.0.ports.now.clone();
        let update = move |mut fresh: BotEventRoutine| {
            let now = now();
            let (from, to) = (fresh.updated_at, now.max(fresh.updated_at + 1));
            fresh.enabled = enabled;
            fresh.updated_at = to;
            let watch = fresh.watch.get_or_insert_default();
            if enabled {
                watch.failures = 0;
                watch.next_check_at = Some(now);
            }
            if let Some(pending) = &mut watch.pending {
                pending.revision = to;
            }
            carry_revision(&mut fresh, from, to);
            Ok(fresh)
        };
        self.mutate(change, update, grant.as_ref()).await
    }

    /// `remove`.
    pub async fn remove(&self, input: Value) -> HostResult<BotConnectorWatchRemoval> {
        let (service, bot_id) = (self.clone(), bot_id_of(&input));
        self.serial(&bot_id.clone(), async move { service.remove_now(&bot_id, &input).await }).await
    }

    async fn remove_now(&self, bot_id: &str, input: &Value) -> HostResult<BotConnectorWatchRemoval> {
        let fields = connector_fields(input, &["botId", "id", "expectedRevision", "mutationId"])?;
        self.bot(bot_id).await?;
        let id = connector_id(fields.get("id"))?;
        connector_id(fields.get("mutationId"))?;
        let expected = fields.get("expectedRevision").cloned();
        let removal = BotConnectorWatchRemoval {
            id: id.clone(),
            revision: format!("deleted:{}", expected.as_ref().and_then(Value::as_str).unwrap_or("undefined")),
            removed: true,
        };
        let now = self.0.ports.now.clone();
        let removed = self
            .transact(bot_id, &id, None, move |mut row, _| {
                if private_of(&row)?.deleted_at.is_some() {
                    return Ok((None, removal));
                }
                check_revision(&row, expected.as_ref())?;
                row.enabled = false;
                row.held = None;
                row.running = None;
                if let Some(watch) = &mut row.watch {
                    watch.pending = None;
                }
                if let Some(private) = &mut row.connector {
                    private.deleted_at = Some(now());
                }
                Ok((Some(row), removal))
            })
            .await?;
        self.cancel_watch(bot_id, &id);
        self.changed(bot_id);
        Ok(removed)
    }

    /// `testCheck`: a preview that never saves a baseline and never runs the Bot.
    pub async fn test_check(&self, input: Value) -> HostResult<BotConnectorWatchTestResult> {
        let fields = connector_fields(&input, &["botId", "id", "expectedRevision", "sourceChoiceId", "condition"])?;
        let bot_id = &bot_id_of(&input);
        self.bot(bot_id).await?;
        let expected = fields.get("expectedRevision");
        let row = match fields.get("id") {
            Some(id) => Some(self.current(bot_id, &connector_id(Some(id))?).await?),
            None => None,
        };
        let (binding, selected) = match &row {
            Some(row) => {
                check_revision(row, expected)?;
                view(row)?;
                if fields.contains_key("sourceChoiceId") || fields.contains_key("condition") {
                    return fail("Choose a saved watch or a draft preview.");
                }
                let private = private_of(row)?;
                (private.binding.clone(), private.condition.clone())
            }
            None => (self.choice(bot_id, fields.get("sourceChoiceId"))?, condition(fields.get("condition"))?),
        };
        let watch = row.as_ref().and_then(|row| row.watch.as_ref());
        let id = row.as_ref().map(|row| row.id.as_str());
        let result = self.read(bot_id, &binding, &selected, watch, &AbortSignal::new(), id).await?;
        if let Some(id) = id {
            check_revision(&self.current(bot_id, id).await?, expected)?;
        }
        let outcome = if result.items.is_empty() {
            "empty"
        } else if watch.is_none_or(|watch| watch.connector_baseline.is_none()) {
            "baseline"
        } else if result.changes.is_empty() {
            "unchanged"
        } else {
            "changed"
        };
        let preview = result.items.iter().take(limits::PREVIEW_ITEMS);
        Ok(BotConnectorWatchTestResult {
            checked_at: self.now(),
            result: outcome.to_owned(),
            item_count: result.items.len(),
            change_count: result.changes.len(),
            preview: preview.map(|item| bounded_connector_text(&item.title, limits::PREVIEW_CHARS)).collect(),
        })
    }

    /// `runNow`.
    pub async fn run_now(&self, input: Value) -> HostResult<BotConnectorWatchRunResult> {
        let (service, bot_id) = (self.clone(), bot_id_of(&input));
        self.serial(&bot_id.clone(), async move { service.start_run(&bot_id, &input).await }).await
    }

    async fn start_run(&self, bot_id: &str, input: &Value) -> HostResult<BotConnectorWatchRunResult> {
        let fields = connector_fields(input, &["botId", "id", "expectedRevision", "mutationId"])?;
        let row = self.current(bot_id, &connector_id(fields.get("id"))?).await?;
        let change = Change::read(bot_id, "run", &fields)?;
        view(&row)?;
        let private = private_of(&row)?;
        if let Some(replay) = private.mutations.iter().find(|receipt| receipt.id == change.mutation_id) {
            if replay.digest != change.digest {
                return refuse(
                    BotConnectorWatchErrorCode::IdempotencyConflict,
                    "This action identity was already used.",
                );
            }
            return aiden_json::from_value(replay.result.clone()).map_err(|error| error.to_string().into());
        }
        check_revision(&row, change.expected_revision.as_ref())?;
        if !row.enabled || self.suspended() || (self.0.ports.is_paused)(bot_id.to_owned()).await? {
            return unavailable("Resume this Bot and watch before running it.");
        }
        let grant = self.authorize_source(bot_id, &private.binding, None).await?;
        let _release = release_after(&grant);
        // Reserves the logical request and its new revision BEFORE dispatch. Receipt expiry can
        // never make its stale expected revision fresh again.
        let key = change.mutation_id.clone();
        let event_id = format!("{}-manual", &digest(&Value::from(key.clone()))[..24]);
        let (revision, mut result) = self.reserve_run(&row.id, change, event_id.clone(), &grant).await?;
        self.changed(bot_id);
        let (signal, service) = (grant.signal.clone(), self.clone());
        let event = BotRoutineEvent {
            event_id: event_id.clone(),
            payload: RUN_NOW_PAYLOAD.to_owned(),
            watch_revision: Some(revision),
            retries: None,
            is_current: Some(Arc::new(move || !signal.is_aborted() && !service.suspended())),
        };
        let emitted = self.0.ports.dispatcher.emit(bot_id, &row.id, event).await?;
        result.admitted = matches!(
            emitted,
            BotRoutineEventOutcome::Queued | BotRoutineEventOutcome::Held | BotRoutineEventOutcome::Duplicate
        );
        if result.admitted || matches!(emitted, BotRoutineEventOutcome::DailyLimit) {
            self.settle_run(bot_id, &row.id, revision, event_id, key, &result).await?;
        }
        self.changed(bot_id);
        Ok(result)
    }

    async fn reserve_run(
        &self,
        id: &str,
        change: Change,
        event_id: String,
        grant: &BotConnectorSourceAdmission,
    ) -> HostResult<(i64, BotConnectorWatchRunResult)> {
        let (service, signal, bot_id) = (self.clone(), grant.signal.clone(), change.bot_id.clone());
        let reserve = move |mut fresh: BotEventRoutine, _: Vec<BotEventRoutine>| {
            check_revision(&fresh, change.expected_revision.as_ref())?;
            view(&fresh)?;
            signal.check()?;
            let private = fresh.connector.take().ok_or_else(gone)?;
            let mut mutations = service.receipts(&private)?;
            let mut watch = fresh.watch.take().unwrap_or_default();
            if watch.pending.is_some() {
                return unavailable("This watch already has a change waiting to run. Let it settle first.");
            }
            let now = service.now();
            let (from, to) = (fresh.updated_at, now.max(fresh.updated_at + 1));
            let result = BotConnectorWatchRunResult { id: fresh.id.clone(), revision: to.to_string(), admitted: true };
            mutations.push(BotConnectorWatchMutation {
                id: change.mutation_id,
                digest: change.digest,
                at: now,
                result: json(&result)?,
            });
            watch.pending = Some(BotWatchPending {
                event_id,
                payload: RUN_NOW_PAYLOAD.to_owned(),
                revision: to,
                next_attempt_at: now,
            });
            fresh.updated_at = to;
            fresh.connector = Some(checked_private(BotConnectorWatchPrivate { mutations, ..private })?);
            fresh.watch = Some(watch);
            carry_revision(&mut fresh, from, to);
            Ok((Some(fresh), (to, result)))
        };
        self.transact(&bot_id, id, Some(grant), reserve).await
    }

    /// Records what the dispatcher answered, when the reserved event is still this one.
    async fn settle_run(
        &self,
        bot_id: &str,
        id: &str,
        revision: i64,
        event_id: String,
        key: String,
        result: &BotConnectorWatchRunResult,
    ) -> HostResult<()> {
        let result = json(result)?;
        let settle = move |mut fresh: BotEventRoutine, _: Vec<BotEventRoutine>| {
            let reserved = fresh.updated_at == revision;
            let (Some(watch), Some(private)) = (&mut fresh.watch, &mut fresh.connector) else {
                return Ok((None, ()));
            };
            if !reserved || watch.pending.as_ref().is_none_or(|pending| pending.event_id != event_id) {
                return Ok((None, ()));
            }
            watch.pending = None;
            for receipt in private.mutations.iter_mut().filter(|receipt| receipt.id == key) {
                receipt.result = result.clone();
            }
            Ok((Some(fresh), ()))
        };
        match self.transact(bot_id, id, None, settle).await {
            // The watch was removed while its event was on its way.
            Err(error) if error == gone() => Ok(()),
            settled => settled,
        }
    }

    /// `check` for [`crate::watch::create_bot_watches`].
    pub async fn check(&self, routine: BotEventRoutine, signal: AbortSignal) -> BotWatchCheck {
        match self.check_source(&routine, &signal).await {
            Ok(check) => check,
            Err(error) => match error.kind {
                ConnectorWatchErrorKind::Interrupted => {
                    BotWatchCheck::Err { error: error.message, pause: false, skipped: true }
                }
                ConnectorWatchErrorKind::Refused => BotWatchCheck::Err {
                    error: bounded_connector_text(&error.message, limits::ERROR_CHARS),
                    pause: true,
                    skipped: false,
                },
                ConnectorWatchErrorKind::Other => BotWatchCheck::failed(
                    "The connector could not be read. Check its existing access in Settings → Skills & Connectors → Connectors.",
                ),
            },
        }
    }

    async fn check_source(&self, routine: &BotEventRoutine, signal: &AbortSignal) -> HostResult<BotWatchCheck> {
        let private = private_of(routine)?;
        let combined = AbortSignal::any(&[signal.clone(), AbortSignal::timeout(CHECK_LIMIT)]);
        let held = self.authorize_source(&routine.bot_id, &private.binding, Some(combined.clone())).await?;
        let released = held.clone();
        // Releases the grant when dropped, so a failed read never keeps it.
        let publication =
            BotWatchPublication::new(held.signal.clone(), publication_guard(&held), move || released.release());
        combined.check()?;
        let result = self
            .read(
                &routine.bot_id,
                &private.binding,
                &private.condition,
                routine.watch.as_ref(),
                &combined,
                Some(&routine.id),
            )
            .await?;
        let changes: Vec<_> =
            result.changes.iter().take(8).map(|change| format!("{}: {}", change.kind, change.title)).collect();
        Ok(BotWatchCheck::Ok {
            bytes: aiden_json::to_string(&json(&result.baseline)?).into_bytes(),
            publication: Some(publication),
            connector: Some(BotWatchConnectorResult {
                item_count: result.items.len(),
                change_count: result.changes.len(),
                payload: bounded_connector_text(&changes.join("\n"), 3_900),
                baseline: result.baseline,
            }),
        })
    }

    /// `authorize` for [`crate::watch::create_bot_watches`] and the dispatcher.
    pub async fn authorize(&self, routine: BotEventRoutine) -> Result<RunGrant, String> {
        let private = routine.connector.filter(|private| private.deleted_at.is_none() && !self.suspended());
        let Some(private) = private else { return Err("This connector watch is unavailable.".to_owned()) };
        match self.authorize_source(&routine.bot_id, &private.binding, None).await {
            Ok(grant) => Ok(RunGrant::new(grant.signal.clone(), move || grant.release())),
            Err(_) => {
                Err("This connector's access changed. Review it in Settings → Skills & Connectors → Connectors."
                    .to_owned())
            }
        }
    }

    /// `rearmSources`: keeps each enabled watch's connector open, and lets the others go.
    pub fn rearm_sources(&self, routines: &[BotEventRoutine]) {
        let bindings = routines.iter().filter(|routine| routine.enabled).filter_map(|routine| {
            routine.connector.as_ref().filter(|private| private.deleted_at.is_none()).map(|private| &private.binding)
        });
        let wanted: HashMap<&str, &BotConnectorWatchBinding> =
            bindings.map(|binding| (binding.server_id.as_str(), binding)).collect();
        let (unwanted, held): (Vec<_>, HashSet<_>) = {
            let mut retained = locked(&self.0.retained_sources);
            let suspended = self.suspended();
            let unwanted = retained.extract_if(|id, _| suspended || !wanted.contains_key(id.as_str())).collect();
            (unwanted, retained.keys().cloned().collect())
        };
        for (_, release) in unwanted {
            release();
        }
        let Some(retain_source) = &self.0.ports.retain_source else { return };
        for (id, binding) in wanted.into_iter().filter(|(id, _)| !held.contains(*id)) {
            if self.suspended() {
                return;
            }
            let Some(release) = retain_source(binding) else { continue };
            let mut retained = locked(&self.0.retained_sources);
            // Suspended or retained meanwhile: this hold has no owner.
            if self.suspended() || retained.contains_key(id) {
                drop(retained);
                release();
            } else {
                retained.insert(id.to_owned(), release);
            }
        }
    }

    /// `pauseBot`.
    pub fn pause_bot(&self, bot_id: &str) {
        self.abort_reads(|read| read.bot_id == bot_id);
    }

    /// `suspend`.
    pub fn suspend(&self) {
        self.0.suspended.store(true, Ordering::SeqCst);
        let released: Vec<_> = locked(&self.0.retained_sources).drain().collect();
        for (_, release) in released {
            release();
        }
        self.abort_reads(|_| true);
    }

    /// `resume`.
    pub fn resume(&self) {
        self.0.suspended.store(false, Ordering::SeqCst);
    }
}

/// Releases a grant when its change ends, also when the change is cancelled.
fn release_after(grant: &BotConnectorSourceAdmission) -> Defer<impl FnOnce() + use<>> {
    let grant = grant.clone();
    Defer::new(move || grant.release())
}

/// The saved baseline, which must still belong to this exact source.
fn saved_baseline(
    previous: Option<&BotConnectorWatchBaseline>,
    binding: &BotConnectorWatchBinding,
) -> HostResult<Option<BotConnectorWatchBaseline>> {
    let previous = previous.map(json).transpose()?;
    parse_connector_baseline(previous.as_ref(), Some(binding)).map_err(|error| error.to_string().into())
}

/// One edited watch. A new source or instruction drops the events it had; the rest follow along.
fn updated(
    row: BotEventRoutine,
    clean: Config,
    binding: BotConnectorWatchBinding,
    now: i64,
) -> HostResult<BotEventRoutine> {
    let private = private_of(&row)?.clone();
    let changed_binding = private.binding != binding;
    let changed_source = changed_binding || private.condition != clean.condition;
    let changed_prompt = row.prompt != clean.prompt;
    let (from, to) = (row.updated_at, now.max(row.updated_at + 1));
    let mut watch = row.watch.clone().unwrap_or_default();
    if changed_source {
        let history = watch.connector_baseline.take().filter(|_| !changed_binding && binding.is_calendar());
        watch = BotWatchState { next_check_at: Some(now), connector_baseline: history, ..BotWatchState::default() };
    } else {
        watch.next_check_at = Some(watch.last_check_at.unwrap_or(now) + clean.check_interval());
    }
    let mut next = BotEventRoutine {
        trigger: BotRoutineTrigger::Watch {
            source: BotWatchSource::Connector { watch_id: row.id.clone() },
            every_minutes: clean.every_minutes,
            agent_proposed: None,
        },
        name: clean.name,
        prompt: clean.prompt,
        updated_at: to,
        connector: Some(BotConnectorWatchPrivate { binding, condition: clean.condition, ..private }),
        ..row
    };
    if changed_source || changed_prompt {
        next.held = None;
        next.running = None;
        watch.pending = None;
    } else {
        if let Some(pending) = &mut watch.pending {
            pending.revision = to;
        }
        carry_revision(&mut next, from, to);
    }
    next.watch = Some(watch);
    Ok(next)
}
