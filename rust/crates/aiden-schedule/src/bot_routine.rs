//! Bot routines: frequency-first schedules, request ids and their run message
//! (`renderer/shared/bot-routine-schedule.ts`, `main/services/scheduled-bot-routines.ts`,
//! `main/services/bot-routines-port.ts`).

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::bot_delivery::{BotDeliveryInput, BotDeliveryOutcome};
use crate::chat_delivery::ScheduledRunTrigger;
use crate::execution::ScheduleExecutionSink;
use crate::types::{ScheduledRun, ScheduledRunResult, ScheduledTask};

use crate::types::{BotRoutineSchedule, BotRoutineTiming};
use crate::tz::validate_timezone;
use aiden_shared::bots::routine_read_scope::parse_bot_routine_approved_read_action_slice;

/// Normalize `approvedReadActions` and `modelAuthoredPrompt` when saving a Bot routine (`normalizeInput`).
pub(crate) fn normalize_bot_routine_read_scope(
    is_bot_routine_non_wakeup: bool,
    existing: Option<&ScheduledTask>,
    next_prompt: Option<&str>,
    input_reads: Option<&[String]>,
    input_model_authored: Option<bool>,
) -> Result<(Option<Vec<String>>, bool), String> {
    if !is_bot_routine_non_wakeup {
        return Ok((None, existing.is_some_and(|ex| ex.model_authored_prompt)));
    }
    let prompt_changed = existing.is_some_and(|ex| ex.prompt.as_deref() != next_prompt);
    let next_reads = match input_reads {
        Some(items) => parse_bot_routine_approved_read_action_slice(items)?,
        None if prompt_changed => None,
        None => match existing.and_then(|ex| ex.approved_read_actions.as_deref()) {
            Some(items) => parse_bot_routine_approved_read_action_slice(items)?,
            None => None,
        },
    };
    let model_authored = input_model_authored.unwrap_or_else(|| existing.is_some_and(|ex| ex.model_authored_prompt));
    Ok((next_reads, model_authored))
}

/// Sanitize `approvedReadActions` on a stored task loaded from disk (`normalizeStoredTask`).
pub(crate) fn sanitize_stored_bot_routine_read_scope(task: &mut ScheduledTask) {
    if task.bot_id.is_none() || task.wake_up.is_some() {
        task.approved_read_actions = None;
        return;
    }
    task.approved_read_actions = task
        .approved_read_actions
        .as_deref()
        .and_then(|items| parse_bot_routine_approved_read_action_slice(items).ok().flatten());
}

/// The token a Bot replies with to stay silent.
pub const BOT_ROUTINE_SILENT_TOKEN: &str = aiden_shared::silent_reply::BOT_SILENT_REPLY;
/// The instruction appended to every routine message.
pub const BOT_ROUTINE_SILENT_INSTRUCTION: &str = "If there is nothing new to report, reply exactly [SILENT].";
pub const BOT_ROUTINE_NAME_LIMIT: usize = 120;
pub const BOT_ROUTINE_PROMPT_LIMIT: usize = 32 * 1024;
pub const BOT_ROUTINE_MAX_MONTH_DAY: u8 = 28;
/// How far back a fire skipped while the Bot was paused is still caught up.
pub const BOT_ROUTINE_CATCH_UP_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

const INVALID: &str = "Invalid routine schedule.";

fn parse_time(value: Option<&Value>) -> Result<(u8, u8), String> {
    let Some(text) = value.and_then(Value::as_str) else { return Err(INVALID.to_owned()) };
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return Err(INVALID.to_owned());
    }
    let digit = |byte: u8| -> Option<u8> { (byte.is_ascii_digit()).then(|| byte - b'0') };
    let (Some(h1), Some(h0), Some(m1), Some(m0)) = (digit(bytes[0]), digit(bytes[1]), digit(bytes[3]), digit(bytes[4]))
    else {
        return Err(INVALID.to_owned());
    };
    let hour = h1 * 10 + h0;
    let minute = m1 * 10 + m0;
    if hour > 23 || minute > 59 {
        return Err(INVALID.to_owned());
    }
    Ok((hour, minute))
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// `parseBotRoutineDate`: a real calendar date `YYYY-MM-DD`.
pub fn parse_bot_routine_date(value: &str) -> Result<(i32, u8, u8), String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(INVALID.to_owned());
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let text = value.get(range)?;
        text.bytes().all(|byte| byte.is_ascii_digit()).then(|| text.parse().ok()).flatten()
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return Err(INVALID.to_owned());
    };
    if !(1..=12).contains(&month) || day < 1 {
        return Err(INVALID.to_owned());
    }
    let month = u8::try_from(month).map_err(|_| INVALID.to_owned())?;
    if day > u32::from(days_in_month(year as i32, month)) {
        return Err(INVALID.to_owned());
    }
    Ok((year as i32, month, u8::try_from(day).map_err(|_| INVALID.to_owned())?))
}

fn exact_keys(record: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    record.len() == keys.len() && keys.iter().all(|key| record.contains_key(*key))
}

/// `parseBotRoutineSchedule`: strict parser for untrusted schedule input.
pub fn parse_bot_routine_schedule(value: &Value) -> Result<BotRoutineSchedule, String> {
    let Some(record) = value.as_object() else { return Err(INVALID.to_owned()) };
    let kind = record.get("kind").and_then(Value::as_str);
    match kind {
        Some("daily") | Some("weekdays") => {
            if !exact_keys(record, &["kind", "time"]) {
                return Err(INVALID.to_owned());
            }
            parse_time(record.get("time"))?;
            let time = record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned();
            Ok(if kind == Some("daily") {
                BotRoutineSchedule::Daily { time }
            } else {
                BotRoutineSchedule::Weekdays { time }
            })
        }
        Some("weekly") => {
            if !exact_keys(record, &["kind", "days", "time"]) {
                return Err(INVALID.to_owned());
            }
            parse_time(record.get("time"))?;
            let Some(days) = record.get("days").and_then(Value::as_array) else { return Err(INVALID.to_owned()) };
            if days.is_empty() || days.len() > 7 {
                return Err(INVALID.to_owned());
            }
            let mut unique = std::collections::BTreeSet::new();
            for day in days {
                let Some(day) = day.as_u64().filter(|day| *day <= 6) else { return Err(INVALID.to_owned()) };
                unique.insert(u8::try_from(day).map_err(|_| INVALID.to_owned())?);
            }
            Ok(BotRoutineSchedule::Weekly {
                days: unique.into_iter().collect(),
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        Some("monthly") => {
            if !exact_keys(record, &["kind", "day", "time"]) {
                return Err(INVALID.to_owned());
            }
            parse_time(record.get("time"))?;
            let Some(day) = record
                .get("day")
                .and_then(Value::as_u64)
                .filter(|day| (1..=u64::from(BOT_ROUTINE_MAX_MONTH_DAY)).contains(day))
            else {
                return Err(INVALID.to_owned());
            };
            Ok(BotRoutineSchedule::Monthly {
                day: u8::try_from(day).map_err(|_| INVALID.to_owned())?,
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        Some("once") => {
            if !exact_keys(record, &["kind", "date", "time"]) {
                return Err(INVALID.to_owned());
            }
            parse_time(record.get("time"))?;
            let Some(date) = record.get("date").and_then(Value::as_str) else { return Err(INVALID.to_owned()) };
            parse_bot_routine_date(date)?;
            Ok(BotRoutineSchedule::Once {
                date: date.to_owned(),
                time: record.get("time").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        _ => Err(INVALID.to_owned()),
    }
}

/// Validates a typed schedule through the strict parser.
pub fn validate_bot_routine_schedule(schedule: &BotRoutineSchedule) -> Result<BotRoutineSchedule, String> {
    let value = serde_json::to_value(schedule).map_err(|_| INVALID.to_owned())?;
    parse_bot_routine_schedule(&value)
}

/// Five-part cron expression for a parsed schedule, interpreted in the routine's timezone.
pub fn bot_routine_cron(schedule: &BotRoutineSchedule) -> Result<String, String> {
    let (hour, minute) = match schedule {
        BotRoutineSchedule::Once { time, .. }
        | BotRoutineSchedule::Daily { time }
        | BotRoutineSchedule::Weekdays { time }
        | BotRoutineSchedule::Weekly { time, .. }
        | BotRoutineSchedule::Monthly { time, .. } => {
            let time_value = Value::String(time.clone());
            parse_time(Some(&time_value))?
        }
    };
    Ok(match schedule {
        BotRoutineSchedule::Daily { .. } => format!("{minute} {hour} * * *"),
        BotRoutineSchedule::Weekdays { .. } => format!("{minute} {hour} * * 1-5"),
        BotRoutineSchedule::Weekly { days, .. } => {
            let list = days.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            format!("{minute} {hour} * * {list}")
        }
        BotRoutineSchedule::Monthly { day, .. } => format!("{minute} {hour} {day} * *"),
        BotRoutineSchedule::Once { date, .. } => {
            let (_, month, day) = parse_bot_routine_date(date)?;
            format!("{minute} {hour} {day} {month} *")
        }
    })
}

/// `parseBotRoutineTiming`: host occurrence facts, or why they are invalid.
pub fn parse_bot_routine_timing(value: &Value) -> Result<BotRoutineTiming, String> {
    let Some(record) = value.as_object() else { return Err("Invalid routine occurrence.".to_owned()) };
    if record.keys().any(|key| key != "scheduledFor" && key != "timezone") {
        return Err("Invalid routine occurrence.".to_owned());
    }
    let scheduled_for = match record.get("scheduledFor") {
        None => None,
        Some(value) => {
            let Some(raw) = value.as_u64().filter(|raw| *raw <= 9_007_199_254_740_991) else {
                return Err("Invalid routine occurrence.".to_owned());
            };
            Some(i64::try_from(raw).map_err(|_| "Invalid routine occurrence.".to_owned())?)
        }
    };
    let timezone = match record.get("timezone") {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else { return Err("Invalid routine occurrence.".to_owned()) };
            if text.trim().is_empty() || text.chars().count() > 100 {
                return Err("Invalid routine occurrence.".to_owned());
            }
            validate_timezone(text).map_err(|_| "Invalid routine occurrence.".to_owned())?;
            Some(text.to_owned())
        }
    };
    if scheduled_for.is_some() && timezone.is_none() {
        return Err("Invalid routine occurrence.".to_owned());
    }
    Ok(BotRoutineTiming { scheduled_for, timezone })
}

/// `isPathSafeBotCapabilityId`: a bounded path-safe id (`BOT_LIMITS.idChars`).
pub fn is_path_safe_bot_capability_id(value: &str, max_scalars: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= max_scalars
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// `botRoutineRetryRequestId`: the request id of a failed fire's delayed retry.
pub fn bot_routine_retry_request_id(failed_run_id: &str, attempt: u8) -> String {
    let base = failed_run_id
        .strip_suffix(":retry-1")
        .or_else(|| failed_run_id.strip_suffix(":retry-2"))
        .unwrap_or(failed_run_id);
    format!("{base}:retry-{attempt}")
}

/// `botRoutineMessage`: the notes it kept, any event block, the person's words and the silence rule.
pub fn bot_routine_message(prompt: &str, notes: &str, event_block: &str) -> String {
    let body = format!("{}\n\n{BOT_ROUTINE_SILENT_INSTRUCTION}", prompt.trim());
    [notes.trim(), event_block.trim(), body.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `isSilentBotRoutineReply`.
pub fn is_silent_bot_routine_reply(text: &str) -> bool {
    aiden_shared::silent_reply::is_silent_reply(text)
}

/// What a routine submission carries to the Bot session (`BotRoutineSessionPort.send` input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineSendInput {
    pub text: String,
    pub request_id: String,
    pub if_not_interrupted: bool,
    pub label: Option<String>,
}

/// A Bot session's answer to `send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineSubmission {
    pub submission_id: String,
    pub deduped: bool,
}

/// What `awaitReply` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineReply {
    Completed { text: String },
    Failed { error: String, detail: Option<String> },
    Interrupted { settled: bool },
}

/// The Bot session and delivery ports a routine run uses (`BotRoutineExecutorPorts` and the
/// delivery funnel).
#[async_trait]
pub trait BotRoutineHost: Send + Sync {
    /// `runtime.routineState(botId)`: `idle`, `running`, `paused`, `interrupted`, `needs_model` or
    /// `unavailable`.
    async fn state(&self, bot_id: &str) -> Result<String, String>;
    async fn send(&self, bot_id: &str, input: BotRoutineSendInput) -> Result<BotRoutineSubmission, String>;
    async fn await_reply(&self, bot_id: &str, submission_id: &str) -> Result<BotRoutineReply, String>;
    async fn mark_silent(&self, bot_id: &str, submission_id: &str) -> Result<(), String>;
    /// Read-only Pi admission lookup by the stable request id (`submissionForRequest`).
    async fn submission_for_request(&self, _bot_id: &str, _request_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// Whether the Bot's wake-up generation still matches (`wakeUpAllowed`). A host that can't
    /// tell never lets a Bot's own wake-up run.
    async fn wake_up_allowed(&self, _bot_id: &str, _generation: Option<&str>) -> Result<bool, String> {
        Ok(false)
    }
    /// The delivery funnel (`botDeliveryFunnel().deliver`).
    async fn deliver(&self, input: BotDeliveryInput) -> Result<BotDeliveryOutcome, String>;
    /// `ipcMain.broadcast("bots:changed", payload)`.
    fn broadcast(&self, payload: Value);
}

/// What started a Bot routine run (`ScheduledTaskExecution::run` options for a Bot task).
#[derive(Debug, Clone, Default)]
pub struct BotRoutineRunOptions {
    pub run_id: Option<String>,
    /// A run id minted by the caller when the trigger doesn't carry one.
    pub fallback_run_id: String,
    pub trigger: Option<ScheduledRunTrigger>,
    /// Flips to `true` when the person pauses, edits or removes the routine, or Aiden quits.
    pub cancel: Option<tokio::sync::watch::Receiver<bool>>,
}

fn trigger_request_id(task_id: &str, trigger: &ScheduledRunTrigger) -> String {
    match trigger {
        ScheduledRunTrigger::Automatic { fire_time } => format!("routine:{task_id}:{fire_time}"),
        ScheduledRunTrigger::Manual { key } => format!("routine:{task_id}:manual-{key}"),
        ScheduledRunTrigger::Trigger { event_summary } => {
            format!("routine:{task_id}:event-{}", event_summary.clone().unwrap_or_default())
        }
    }
}

fn durable_fire(trigger: &ScheduledRunTrigger) -> bool {
    matches!(trigger, ScheduledRunTrigger::Automatic { .. })
}

struct RoutineOutcome {
    result: ScheduledRunResult,
    reason: Option<&'static str>,
    output: String,
    error: Option<String>,
    /// Whether the person should hear about this run.
    surface: bool,
    /// The Bot may already have the message: the fire keeps its receipt and is observed later.
    uncertain: bool,
}

impl RoutineOutcome {
    fn new(result: ScheduledRunResult) -> Self {
        Self { result, reason: None, output: String::new(), error: None, surface: false, uncertain: false }
    }

    fn skipped(reason: &'static str) -> Self {
        Self { reason: Some(reason), ..Self::new(ScheduledRunResult::Skipped) }
    }

    fn unknown(error: &str) -> Self {
        Self { error: Some(message(error)), uncertain: true, ..Self::new(ScheduledRunResult::Blocked) }
    }
}

/// `message(error)`: this text becomes the run's error, the notification and the phone preview, so
/// provider words are credential-redacted before they leave.
fn message(error: &str) -> String {
    aiden_shared::redaction::redact_credential_tokens(error, "[redacted]").chars().take(4_096).collect()
}

/// "3:10 PM" in `zone`, for what a wake-up says when it fires.
fn wake_up_clock(timestamp: i64, zone: &str) -> String {
    let seconds = timestamp.div_euclid(1_000);
    let Some(local) =
        crate::tz::to_local_datetime(zone, seconds).or_else(|| crate::tz::to_local_datetime("UTC", seconds))
    else {
        return String::new();
    };
    let (hour, half) = match local.hour() {
        0 => (12, "AM"),
        hour @ 1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        hour => (hour - 12, "PM"),
    };
    format!("{hour}:{:02} {half}", local.minute())
}

/// `botWakeUpPrompt`: the Bot's own note, framed so the Bot knows it set this itself (and when),
/// not that the person asked just now.
pub fn bot_wake_up_prompt(set_at: i64, note: &str, zone: &str) -> String {
    format!("You set this wake-up at {}: {}", wake_up_clock(set_at, zone), note.trim())
}

/// `execute`: one submission and its reply. `Err` is a failure the person hears about.
async fn execute(
    host: &dyn BotRoutineHost,
    bot_id: &str,
    task: &ScheduledTask,
    trigger: &ScheduledRunTrigger,
    request_id: &str,
) -> Result<RoutineOutcome, String> {
    let replayable = durable_fire(trigger);
    let note = task.prompt.as_deref().unwrap_or_default().trim();
    if note.is_empty() {
        return Err("This routine has no message.".to_owned());
    }
    match host.state(bot_id).await?.as_str() {
        "paused" => return Ok(RoutineOutcome::skipped("paused_by_person")),
        "interrupted" => return Ok(RoutineOutcome::skipped("bot_paused")),
        "needs_model" => return Err("This Bot needs an AI model before its routines can run.".to_owned()),
        "unavailable" => return Err("Bots are open in another Aiden window.".to_owned()),
        _ => {}
    }
    let prompt = match &task.wake_up {
        Some(wake_up) => {
            if !host.wake_up_allowed(bot_id, wake_up.generation.as_deref()).await? {
                return Ok(RoutineOutcome {
                    error: Some("This wake-up was turned off.".to_owned()),
                    ..RoutineOutcome::new(ScheduledRunResult::Blocked)
                });
            }
            bot_wake_up_prompt(wake_up.set_at, note, &task.timezone)
        }
        None => note.to_owned(),
    };
    let label = task.name.trim();
    let input = BotRoutineSendInput {
        text: bot_routine_message(&prompt, "", ""),
        request_id: request_id.to_owned(),
        if_not_interrupted: true,
        label: (!label.is_empty()).then(|| label.to_owned()),
    };
    let submission = match host.send(bot_id, input).await {
        Ok(submission) => submission,
        Err(error) => {
            // A failed send may have reached the Bot before its answer was lost.
            if replayable && !matches!(host.submission_for_request(bot_id, request_id).await, Ok(None)) {
                return Ok(RoutineOutcome::unknown(&error));
            }
            return Err(error);
        }
    };
    if submission.deduped {
        return Ok(RoutineOutcome::skipped("duplicate"));
    }
    match host.await_reply(bot_id, &submission.submission_id).await {
        Ok(BotRoutineReply::Completed { text }) if is_silent_bot_routine_reply(&text) => {
            match host.mark_silent(bot_id, &submission.submission_id).await {
                Err(error) if replayable => Ok(RoutineOutcome::unknown(&error)),
                Err(error) => Err(error),
                Ok(()) => Ok(RoutineOutcome::new(ScheduledRunResult::Silent)),
            }
        }
        Ok(BotRoutineReply::Completed { text }) => {
            Ok(RoutineOutcome { output: text, surface: true, ..RoutineOutcome::new(ScheduledRunResult::Success) })
        }
        Ok(BotRoutineReply::Failed { error, detail }) => Err(detail.unwrap_or(error)),
        Ok(BotRoutineReply::Interrupted { settled }) => {
            if replayable && !settled {
                return Ok(RoutineOutcome::unknown("The Bot turn is waiting for Resume."));
            }
            // Paused mid-run: the person stopped it on purpose, so nothing surfaces.
            if host.state(bot_id).await.is_ok_and(|state| state == "paused") {
                return Ok(RoutineOutcome::skipped("paused_by_person"));
            }
            Err("The Bot was interrupted while working on this routine.".to_owned())
        }
        Err(error) if replayable => Ok(RoutineOutcome::unknown(&error)),
        Err(error) => Err(error),
    }
}

/// `createBotRoutineExecutor().run(...)`: one recorded run, its delivery and `bots:changed`.
///
/// Replaying a claimed fire, catch-ups, delayed retries, event runs, notes and healing come with
/// `scheduled-bot-routines.test.ts` and `bot-routine-recovery.test.ts`.
pub async fn run_bot_routine(
    host: std::sync::Arc<dyn BotRoutineHost>,
    sink: &dyn ScheduleExecutionSink,
    task: ScheduledTask,
    options: BotRoutineRunOptions,
) -> Result<ScheduledRun, String> {
    let Some(bot_id) = task.bot_id.clone() else {
        return Err("This scheduled task is not a Bot routine.".to_owned());
    };
    let started_at = sink.now_ms();
    let trigger = options.trigger.clone().unwrap_or_else(|| {
        let key = options.run_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        ScheduledRunTrigger::Manual { key }
    });
    let request_id = trigger_request_id(&task.id, &trigger);
    // A pause, an edit, a removal or a quit waits for this run: it must not wait for the Bot.
    let mut cancel = options.cancel.clone();
    let cancelled = async {
        let gone = match cancel.as_mut() {
            Some(cancel) => cancel.wait_for(|cancelled| *cancelled).await.is_err(),
            None => true,
        };
        if gone {
            std::future::pending::<()>().await;
        }
    };
    let outcome = tokio::select! {
        biased;
        () = cancelled => RoutineOutcome {
            error: Some("Routine was cancelled.".to_owned()),
            uncertain: durable_fire(&trigger),
            ..RoutineOutcome::new(ScheduledRunResult::Blocked)
        },
        outcome = execute(host.as_ref(), &bot_id, &task, &trigger, &request_id) => outcome.unwrap_or_else(|error| {
            RoutineOutcome {
                error: Some(message(&error)),
                surface: true,
                ..RoutineOutcome::new(ScheduledRunResult::Error)
            }
        }),
    };
    let durable = durable_fire(&trigger);
    let chosen_id = if outcome.reason == Some("duplicate") || outcome.uncertain {
        options.fallback_run_id.clone()
    } else if durable {
        request_id.clone()
    } else {
        options.run_id.clone().unwrap_or_else(|| options.fallback_run_id.clone())
    };
    let run = sink
        .record_run(ScheduledRun {
            id: chosen_id,
            task_id: task.id.clone(),
            started_at,
            finished_at: sink.now_ms(),
            result: outcome.result,
            output: outcome.output.clone(),
            error: outcome.error.clone(),
            chat_id: None,
            cancelled: None,
            skip_reason: outcome.reason.map(str::to_owned),
            by_hand: None,
        })
        .await?;
    if outcome.surface {
        let title = {
            let trimmed = task.name.trim();
            if trimmed.is_empty() { "Routine".to_owned() } else { trimmed.to_owned() }
        };
        let delivery = BotDeliveryInput {
            bot_id: bot_id.clone(),
            class: "routine_result".to_owned(),
            dedupe_key: request_id.clone(),
            title,
            body: outcome.error.clone().unwrap_or_else(|| outcome.output.clone()),
            status: if outcome.result == ScheduledRunResult::Error {
                "failed".to_owned()
            } else {
                "succeeded".to_owned()
            },
            routine_task: Some(task.clone()),
            request_id: Some(request_id.clone()),
            chat_id: task.chat_id.clone(),
            quiet: None,
        };
        if host.deliver(delivery).await.is_err() {
            // The run is durable. Keep its fire receipt so the hand-off can be tried again without
            // running the Bot again.
            host.broadcast(json!({ "taskId": task.id, "botId": bot_id, "run": run }));
            return Ok(run);
        }
    }
    if durable && !outcome.uncertain {
        sink.settle_routine_fire(&task.id, &request_id).await;
    }
    host.broadcast(json!({ "taskId": task.id, "botId": bot_id, "run": run }));
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schedules_parse_strictly_and_derive_cron() {
        let daily = parse_bot_routine_schedule(&json!({"kind": "daily", "time": "09:00"})).unwrap();
        assert_eq!(bot_routine_cron(&daily).unwrap(), "0 9 * * *");
        let weekly =
            parse_bot_routine_schedule(&json!({"kind": "weekly", "days": [6, 0, 6], "time": "08:41"})).unwrap();
        assert_eq!(weekly, BotRoutineSchedule::Weekly { days: vec![0, 6], time: "08:41".into() });
        assert_eq!(bot_routine_cron(&weekly).unwrap(), "41 8 * * 0,6");
        assert!(parse_bot_routine_schedule(&json!({"kind": "monthly", "day": 29, "time": "09:00"})).is_err());
        assert!(parse_bot_routine_schedule(&json!({"kind": "once", "date": "2026-02-29", "time": "09:00"})).is_err());
    }
}
