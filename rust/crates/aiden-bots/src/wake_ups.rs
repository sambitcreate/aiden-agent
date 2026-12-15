//! A Bot's own bounded wake-ups (`main/services/bot-wake-ups/{wake-ups,wake-up-tool}.ts`,
//! `main/services/wake-up-time.ts` and `renderer/shared/bot-wake-ups.ts`).
//!
//! A wake-up is a one-time Bot routine marked `wakeUp`, so it fires through the routine machinery.
//! This module owns only the bounds: when, how many, and how long the note may be.

use std::sync::Arc;

use aiden_schedule::cron::next_scheduled_run;
use serde_json::{Value, json};
use time::Date;

use crate::json_file::KeyedLocks;
use crate::memory::transcript::ToolDeclaration;
use crate::scheduled_routines::{
    BOT_ROUTINE_CATCH_UP_WINDOW_MS, BotRoutineCreateInput, BotRoutineDeleteInput, BotRoutineSchedule,
    BotRoutineService, ScheduledTask, ScheduledWakeUp, is_spent_bot_wake_up, next_routine_fire_ms,
};
use crate::timezone::local_parts;

/// `BOT_WAKE_UP_TOOL_NAME`.
pub const BOT_WAKE_UP_TOOL_NAME: &str = "wake_up";
/// The transcript entry the tool appends when it sets a wake-up (the chat chip).
pub const BOT_WAKE_UP_ENTRY_KIND: &str = "aiden.wake-up";
/// The routine name every wake-up carries, on the profile and on phones.
pub const BOT_WAKE_UP_ROUTINE_NAME: &str = "Wake-up";
/// `BOT_WAKE_UP_LIMITS.minMinutes`.
pub const BOT_WAKE_UP_MIN_MINUTES: i64 = 1;
/// `BOT_WAKE_UP_LIMITS.maxMinutes`: a wake-up is a short follow-up, not a schedule.
pub const BOT_WAKE_UP_MAX_MINUTES: i64 = 24 * 60;
/// `BOT_WAKE_UP_LIMITS.maxPending`.
pub const BOT_WAKE_UP_MAX_PENDING: usize = 3;
/// `BOT_WAKE_UP_LIMITS.noteChars`.
pub const BOT_WAKE_UP_NOTE_CHARS: usize = 500;

const MINUTE_MS: i64 = 60_000;
/// A fire is never set closer than this, so the minute can't pass while it is saved.
const HEADWAY_MS: i64 = 30_000;
const INVALID_TIME_MESSAGE: &str = "Pick in_minutes from 1 to 1440, or a local time \"HH:MM\" within the next 24 hours. A time in the hour a daylight-saving change repeats can't be set; pick one after it.";

/// Input timing for a wake-up (`in_minutes` or local `at: "HH:MM"`).
#[derive(Debug, Clone, PartialEq)]
pub enum BotWakeUpWhen {
    /// Relative delay in whole minutes (`1..=1440`).
    InMinutes(f64),
    /// Local wall-clock time (`HH:MM`).
    At(String),
}

/// The minute a wake-up fires and the one-time schedule that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBotWakeUpTime {
    /// Epoch ms when it will fire (on a whole minute).
    pub fire_at: i64,
    /// Local schedule.
    pub schedule: BotRoutineSchedule,
}

fn parse_hhmm(value: &str) -> Option<(u8, u8)> {
    let (hour, minute) = value.trim().split_once(':')?;
    let two = |text: &str| text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_digit());
    if !two(hour) || !two(minute) {
        return None;
    }
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// `localClockParts`: the local date and clock time of `at_ms` in `zone`.
fn local_clock(at_ms: i64, zone: &str) -> Option<(String, String)> {
    let (year, month, day, hour, minute) = local_parts(zone, at_ms.div_euclid(1_000))?;
    Some((format!("{year:04}-{month:02}-{day:02}"), format!("{hour:02}:{minute:02}")))
}

/// The minute `when` names, or `None` when it is out of bounds (`resolveBotWakeUpTime`). A time the
/// schedule can't name is refused: the second pass through an hour a daylight-saving change repeats
/// reads the same as the first, and the routine would fire at the first.
pub fn resolve_bot_wake_up_time(when: &BotWakeUpWhen, now_ms: i64, zone: &str) -> Option<ResolvedBotWakeUpTime> {
    let fire_at = match when {
        BotWakeUpWhen::InMinutes(minutes) => {
            let bounds = BOT_WAKE_UP_MIN_MINUTES as f64..=BOT_WAKE_UP_MAX_MINUTES as f64;
            if minutes.fract() != 0.0 || !bounds.contains(minutes) {
                return None;
            }
            let at = (now_ms + *minutes as i64 * MINUTE_MS).div_euclid(MINUTE_MS) * MINUTE_MS;
            if at - now_ms < HEADWAY_MS { at + MINUTE_MS } else { at }
        }
        BotWakeUpWhen::At(text) => {
            let (hour, minute) = parse_hhmm(text)?;
            let at = next_scheduled_run(&format!("{minute} {hour} * * *"), zone, now_ms).ok()?;
            // A daylight-saving change can stretch "tomorrow at this time" past a day.
            if at - now_ms > (BOT_WAKE_UP_MAX_MINUTES + 60) * MINUTE_MS {
                return None;
            }
            at
        }
    };
    let (date, time) = local_clock(fire_at, zone)?;
    let schedule = BotRoutineSchedule::Once { date, time };
    (next_routine_fire_ms(&schedule, zone, now_ms) == Ok(Some(fire_at)))
        .then_some(ResolvedBotWakeUpTime { fire_at, schedule })
}

/// Human-readable clock string for a wake-up chip (`botWakeUpWhen`).
pub fn bot_wake_up_when(fire_at_ms: i64, now_ms: i64, tz: &str) -> String {
    let (fy, fm, fd_num, fh, fmin) = local_parts(tz, fire_at_ms.div_euclid(1_000)).unwrap_or((1970, 1, 1, 0, 0));
    let (ny, nm, nd_num, _, _) = local_parts(tz, now_ms.div_euclid(1_000)).unwrap_or((1970, 1, 1, 0, 0));
    let hour12 = match fh % 12 {
        0 => 12,
        h => h,
    };
    let ampm = if fh < 12 { "AM" } else { "PM" };
    let time_str = format!("{hour12}:{fmin:02} {ampm}");

    let fire_date =
        Date::from_calendar_date(fy, time::Month::try_from(fm).unwrap_or(time::Month::January), fd_num).ok();
    let now_date = Date::from_calendar_date(ny, time::Month::try_from(nm).unwrap_or(time::Month::January), nd_num).ok();

    if let (Some(fd), Some(nd)) = (fire_date, now_date) {
        let diff = (fd - nd).whole_days();
        if diff == 0 {
            return format!("at {time_str}");
        }
        if diff == 1 {
            return format!("tomorrow at {time_str}");
        }
        let month_abbr = match fm {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "May",
            6 => "Jun",
            7 => "Jul",
            8 => "Aug",
            9 => "Sep",
            10 => "Oct",
            11 => "Nov",
            _ => "Dec",
        };
        return format!("on {month_abbr} {fd_num} at {time_str}");
    }
    format!("at {time_str}")
}

/// One wake-up (`BotWakeUp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotWakeUp {
    /// The routine's id.
    pub id: String,
    /// When it fires (epoch ms, minute resolution).
    pub fire_at: i64,
    /// The same moment as the host's local clock reads it: `YYYY-MM-DD HH:MM`.
    pub local_time: String,
    /// The Bot's note to itself.
    pub note: String,
    /// When the Bot set it (epoch ms).
    pub set_at: i64,
}

/// Why a wake-up call was refused (`BotWakeUpOutcome` with `ok: false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotWakeUpRefusal {
    /// `"invalid_time" | "invalid_note" | "too_many_pending" | "not_found" | "off"`.
    pub code: &'static str,
    /// What the model reads.
    pub message: String,
    /// The pending wake-ups, soonest first, where they help the Bot choose.
    pub pending: Option<Vec<BotWakeUp>>,
}

impl BotWakeUpRefusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), pending: None }
    }
}

/// A wake-up call's answer, or the store's own failure.
pub type BotWakeUpOutcome = Result<Result<BotWakeUp, BotWakeUpRefusal>, String>;

/// `BotWakeUpDependencies`.
pub struct BotWakeUpDependencies {
    /// Every scheduled task.
    pub list: Arc<dyn Fn() -> Vec<ScheduledTask> + Send + Sync>,
    /// The Bot routine service.
    pub routines: BotRoutineService,
    /// The zone wake-ups are set and shown in (the host's, like every Bot routine).
    pub timezone: Arc<dyn Fn() -> String + Send + Sync>,
    /// The per-Bot switch's generation, read at call time; `None` while it is off.
    pub generation: Arc<WakeUpGenerationFn>,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// Reads a Bot's wake-up switch generation; `None` while it is off.
pub type WakeUpGenerationFn = dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync;

/// A Bot's wake-ups (`createBotWakeUps`).
pub struct BotWakeUps {
    deps: BotWakeUpDependencies,
    // One change at a time per Bot, so two calls in one turn can't both pass the cap.
    serial: KeyedLocks,
}

impl BotWakeUps {
    /// Wake-ups over the schedule store and routine service.
    pub fn new(deps: BotWakeUpDependencies) -> Self {
        Self { deps, serial: KeyedLocks::default() }
    }

    fn project(&self, task: &ScheduledTask) -> BotWakeUp {
        let fire_at = task.next_run_at.unwrap_or(0);
        let zone = if task.timezone.is_empty() { (self.deps.timezone)() } else { task.timezone.clone() };
        let (date, time) = local_clock(fire_at, &zone).unwrap_or_default();
        BotWakeUp {
            id: task.id.clone(),
            fire_at,
            local_time: format!("{date} {time}"),
            note: task.prompt.clone().unwrap_or_default(),
            set_at: task.wake_up.as_ref().map_or(task.created_at, |wake_up| wake_up.set_at),
        }
    }

    fn pending_tasks(&self, bot_id: &str) -> Vec<ScheduledTask> {
        let mut tasks = (self.deps.list)();
        tasks.retain(|task| {
            task.bot_id.as_deref() == Some(bot_id)
                && task.wake_up.is_some()
                && task.enabled
                && task.next_run_at.is_some()
        });
        tasks.sort_by_key(|task| task.next_run_at);
        tasks
    }

    /// The Bot's wake-ups still waiting for their time, soonest first.
    pub fn pending(&self, bot_id: &str) -> Vec<BotWakeUp> {
        self.pending_tasks(bot_id).iter().map(|task| self.project(task)).collect()
    }

    /// In the background: settling a wake-up's issues appends to this Bot's chat, which waits for
    /// the calling tool's turn to end.
    fn delete(&self, bot_id: &str, id: &str, expected_updated_at: Option<i64>) -> Result<(), String> {
        self.deps.routines.delete_in_background(BotRoutineDeleteInput {
            bot_id: bot_id.into(),
            id: id.into(),
            expected_updated_at,
        })
    }

    /// Spent wake-ups stay for the catch-up window, then go.
    fn prune(&self, bot_id: &str) {
        let cutoff = (self.deps.now)() - BOT_ROUTINE_CATCH_UP_WINDOW_MS;
        for task in (self.deps.list)() {
            if task.bot_id.as_deref() == Some(bot_id)
                && is_spent_bot_wake_up(&task)
                && task.last_run_at.unwrap_or(0) < cutoff
            {
                let _ = self.delete(bot_id, &task.id, None).ok();
            }
        }
    }

    /// Set a wake-up for `bot_id`.
    pub fn set(&self, bot_id: &str, when: &BotWakeUpWhen, note: &str) -> BotWakeUpOutcome {
        let note = note.trim();
        if note.is_empty() || note.chars().count() > BOT_WAKE_UP_NOTE_CHARS {
            return Ok(Err(BotWakeUpRefusal::new(
                "invalid_note",
                format!("Write a note of 1 to {BOT_WAKE_UP_NOTE_CHARS} characters for your future self."),
            )));
        }
        self.serial.with(bot_id, || {
            // Read inside the queue: a switch turned off before this runs wins, and one turned off
            // after it is followed by `cancel_all` in the same queue.
            let Some(generation) = (self.deps.generation)(bot_id)? else {
                return Ok(Err(BotWakeUpRefusal::new("off", "The person turned off wake-ups for this Bot.")));
            };
            let invalid_time = || Ok(Err(BotWakeUpRefusal::new("invalid_time", INVALID_TIME_MESSAGE)));
            let zone = (self.deps.timezone)();
            let set_at = (self.deps.now)();
            let Some(resolved) = resolve_bot_wake_up_time(when, set_at, &zone) else {
                return invalid_time();
            };
            self.prune(bot_id);
            let current = self.pending(bot_id);
            if current.len() >= BOT_WAKE_UP_MAX_PENDING {
                let message =
                    format!("You already have {} wake-ups pending. Cancel one before setting another.", current.len());
                return Ok(Err(BotWakeUpRefusal { code: "too_many_pending", message, pending: Some(current) }));
            }
            let created = self.deps.routines.create(BotRoutineCreateInput {
                bot_id: bot_id.into(),
                name: BOT_WAKE_UP_ROUTINE_NAME.into(),
                schedule: resolved.schedule,
                prompt: note.into(),
                timezone: Some(zone.clone()),
                source_proposal_id: None,
                wake_up: Some(ScheduledWakeUp {
                    set_at,
                    generation: Some(generation).filter(|generation| !generation.is_empty()),
                }),
                enabled: None,
            });
            // The minute passed while the routine was saved (an `at` set for the next minute).
            let Ok(routine) = created else {
                return invalid_time();
            };
            let (date, time) = local_clock(resolved.fire_at, &zone).unwrap_or_default();
            Ok(Ok(BotWakeUp {
                id: routine.id,
                fire_at: routine.next_run_at.unwrap_or(resolved.fire_at),
                local_time: format!("{date} {time}"),
                note: note.into(),
                set_at,
            }))
        })
    }

    /// Cancel one pending wake-up of `bot_id`.
    pub fn cancel(&self, bot_id: &str, id: &str) -> BotWakeUpOutcome {
        self.serial.with(bot_id, || {
            let Some(task) = self.pending_tasks(bot_id).into_iter().find(|task| task.id == id) else {
                return Ok(Err(BotWakeUpRefusal {
                    code: "not_found",
                    message: "No pending wake-up has that id.".into(),
                    pending: Some(self.pending(bot_id)),
                }));
            };
            self.delete(bot_id, &task.id, Some(task.updated_at))?;
            Ok(Ok(self.project(&task)))
        })
    }

    /// Remove every wake-up the Bot set (the person turned the switch off), including one that fired
    /// while the Bot was paused and is still owed a catch-up, or one whose fire is still being
    /// recovered. Returns how many had not run yet.
    pub fn cancel_all(&self, bot_id: &str) -> Result<usize, String> {
        self.serial.with(bot_id, || {
            let mut cancelled = 0;
            for task in (self.deps.list)() {
                if task.bot_id.as_deref() != Some(bot_id) || task.wake_up.is_none() {
                    continue;
                }
                let ran = is_spent_bot_wake_up(&task) && task.last_result.as_deref() != Some("skipped");
                if let Err(error) = self.delete(bot_id, &task.id, None) {
                    // Removed a moment ago (the person cancelled it from the chat or the profile):
                    // nothing is left to cancel, so go on with the rest.
                    if (self.deps.list)().iter().any(|each| each.id == task.id) {
                        return Err(error);
                    }
                    continue;
                }
                cancelled += usize::from(!ran);
            }
            Ok(cancelled)
        })
    }
}

/// What the model is told about `wake_up`.
pub fn wake_up_tool_declaration() -> ToolDeclaration {
    ToolDeclaration {
        name: BOT_WAKE_UP_TOOL_NAME.into(),
        description: format!(
            "Set a one-time wake-up for yourself in this chat, when you told the person you would check back on something. It fires once, here, with your note, as \"You set this wake-up at …: <note>\". Use in_minutes ({BOT_WAKE_UP_MIN_MINUTES}-{BOT_WAKE_UP_MAX_MINUTES}) or a local 24-hour time \"HH:MM\" within the next 24 hours, and a note of at most {BOT_WAKE_UP_NOTE_CHARS} characters saying what to do. At most {BOT_WAKE_UP_MAX_PENDING} can be pending. The person sees each one and can cancel it. For anything that repeats, propose a routine instead. Actions: set, list, cancel (by id from list)."
        ),
        parameters: json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": { "anyOf": [
                    { "type": "string", "const": "set" },
                    { "type": "string", "const": "list" },
                    { "type": "string", "const": "cancel" }
                ] },
                "in_minutes": {
                    "type": "integer",
                    "minimum": BOT_WAKE_UP_MIN_MINUTES,
                    "maximum": BOT_WAKE_UP_MAX_MINUTES
                },
                "at": { "type": "string", "description": "Local 24-hour time \"HH:MM\" within the next 24 hours." },
                "note": { "type": "string", "maxLength": BOT_WAKE_UP_NOTE_CHARS },
                "id": { "type": "string", "description": "The wake-up to cancel." }
            },
            "additionalProperties": false
        }),
    }
}

fn model_view(wake_up: &BotWakeUp) -> Value {
    json!({ "id": wake_up.id, "at": wake_up.local_time, "note": wake_up.note })
}

/// Output of [`execute_wake_up_tool`].
#[derive(Debug, Clone)]
pub struct WakeUpToolOutput {
    /// Whether the tool returned an error.
    pub is_error: bool,
    /// JSON body.
    pub body: Value,
}

impl WakeUpToolOutput {
    fn ok(body: Value) -> Result<Self, String> {
        Ok(Self { is_error: false, body })
    }

    fn refused(code: &str, message: &str, pending: Option<&[BotWakeUp]>) -> Result<Self, String> {
        let mut body = json!({ "ok": false, "code": code, "message": message });
        if let Some(pending) = pending {
            body["pending"] = pending.iter().map(model_view).collect();
        }
        Ok(Self { is_error: true, body })
    }
}

/// Run one `wake_up` call (`createWakeUpTool`). `append_chip` adds the chat chip to the calling
/// conversation.
pub fn execute_wake_up_tool(
    bot_id: &str,
    wake_ups: &BotWakeUps,
    params: &Value,
    mut append_chip: impl FnMut(&str, Value) -> Result<(), String>,
) -> Result<WakeUpToolOutput, String> {
    let refused = |code, message| WakeUpToolOutput::refused(code, message, None);
    match params.get("action").and_then(Value::as_str) {
        Some("list") => {
            let pending: Vec<Value> = wake_ups.pending(bot_id).iter().map(model_view).collect();
            WakeUpToolOutput::ok(json!({ "ok": true, "pending": pending }))
        }
        Some("cancel") => {
            let id = params.get("id").and_then(Value::as_str).unwrap_or("").trim();
            if id.is_empty() {
                return refused("invalid_id", "cancel needs the id of a pending wake-up.");
            }
            match wake_ups.cancel(bot_id, id)? {
                Ok(cancelled) => WakeUpToolOutput::ok(json!({ "ok": true, "cancelled": model_view(&cancelled) })),
                Err(refusal) => WakeUpToolOutput::refused(
                    refusal.code,
                    &refusal.message,
                    Some(refusal.pending.as_deref().unwrap_or_default()),
                ),
            }
        }
        Some("set") => {
            let when = match (params.get("in_minutes"), params.get("at")) {
                (Some(_), Some(_)) | (None, None) => {
                    return refused("invalid_time", "Give exactly one of in_minutes or at.");
                }
                (Some(minutes), None) => minutes.as_f64().map(BotWakeUpWhen::InMinutes),
                (None, Some(at)) => at.as_str().map(|at| BotWakeUpWhen::At(at.into())),
            };
            let Some(when) = when else {
                return refused("invalid_time", "in_minutes is a number and at is \"HH:MM\".");
            };
            let note = params.get("note").and_then(Value::as_str).unwrap_or("");
            let wake_up = match wake_ups.set(bot_id, &when, note)? {
                Ok(wake_up) => wake_up,
                Err(refusal) => {
                    return WakeUpToolOutput::refused(refusal.code, &refusal.message, refusal.pending.as_deref());
                }
            };
            append_chip(
                BOT_WAKE_UP_ENTRY_KIND,
                json!({ "wakeUpId": wake_up.id, "fireAt": wake_up.fire_at, "note": wake_up.note }),
            )?;
            WakeUpToolOutput::ok(json!({
                "ok": true,
                "wakeUp": model_view(&wake_up),
                "message": "Set. The person sees it in the chat and can cancel it. Tell them briefly when you'll check back.",
            }))
        }
        _ => refused("invalid_action", "Use set, list or cancel."),
    }
}
