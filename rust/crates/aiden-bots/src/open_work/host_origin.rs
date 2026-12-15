//! Host routine origin resolver and sender adapter
//! (`main/services/bot-open-work-host-origin.ts`).

use crate::open_work::provenance::{
    BotRoutineInputOrigin, IssuedBotRoutineInputOrigin, issue_bot_routine_input_origin,
};

/// Minimal scheduled task view needed to verify routine origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineOriginTask {
    /// Task/routine id.
    pub id: String,
    /// Owning Bot id.
    pub bot_id: Option<String>,
    /// Whether this is a self-wake-up (cannot originate Open Work).
    pub wake_up: bool,
    /// Pending routine fire request ids.
    pub pending_routine_fires: Vec<String>,
}

/// Minimal recorded run view needed to verify routine origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineOriginRun {
    /// Run/request id.
    pub id: String,
    /// Task id.
    pub task_id: String,
    /// Run result (`"success" | "error" | "silent" | ...`).
    pub result: String,
}

/// Minimal event routine view needed to verify event routine origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineOriginEvent {
    /// Event routine id.
    pub id: String,
    /// Owning Bot id.
    pub bot_id: String,
    /// Whether connector was deleted.
    pub deleted: bool,
    /// Currently running request ids.
    pub running_request_ids: Vec<String>,
}

/// Extract the routine task id from a `routine:<taskId>:<suffix>` request id.
/// A turn reporting that a Bot's started chats ended (`routine:chatdone:…`) runs like a routine
/// but belongs to none, so it returns `None`.
pub fn bot_routine_task_id_of(request_id: &str) -> Option<&str> {
    if request_id.starts_with(crate::ingress::BOT_CHAT_ENDING_REQUEST_PREFIX) {
        return None;
    }
    let rest = request_id.strip_prefix("routine:")?;
    let (id, suffix) = rest.split_once(':')?;
    if id.is_empty() || suffix.is_empty() {
        return None;
    }
    Some(id)
}

/// Build the canonical request id for a manual routine trigger (`routine:<taskId>:manual:<key>`).
pub fn bot_routine_manual_request_id(task_id: &str, key: &str) -> String {
    format!("routine:{task_id}:manual:{key}")
}

/// Ports for [`create_bot_open_work_routine_origin`].
pub trait RoutineOriginLookupPorts: Send + Sync {
    /// Lookup scheduled task by id.
    fn task(&self, id: &str) -> Result<Option<RoutineOriginTask>, String>;
    /// Lookup recorded run by `(task_id, run_id)`.
    fn run(&self, task_id: &str, run_id: &str) -> Result<Option<RoutineOriginRun>, String>;
    /// List event routines for `bot_id`.
    fn events(&self, bot_id: &str) -> Result<Vec<RoutineOriginEvent>, String>;
}

/// Verify whether `(bot_id, request_id)` belongs to an accepted person-created routine.
pub fn create_bot_open_work_routine_origin(
    ports: &dyn RoutineOriginLookupPorts,
    bot_id: &str,
    request_id: &str,
    stored_origin: Option<&BotRoutineInputOrigin>,
) -> Result<Option<(String, String)>, String> {
    let Some(id) = bot_routine_task_id_of(request_id) else {
        return Ok(None);
    };
    if let Some(hosted) = stored_origin
        && (hosted.version != 1 || hosted.bot_id != bot_id || hosted.routine_id != id || hosted.run_id != request_id)
    {
        return Ok(None);
    }
    if let Some(task) = ports.task(id)? {
        if task.bot_id.as_deref() != Some(bot_id) || task.wake_up {
            return Ok(None);
        }
        if let Some(hosted) = stored_origin
            && hosted.kind != "event"
        {
            return Ok(Some((id.to_owned(), request_id.to_owned())));
        }
        let accepted = task.pending_routine_fires.iter().any(|r| r == request_id);
        let run_ok = if accepted {
            false
        } else {
            ports.run(id, request_id)?.is_some_and(|run| {
                run.task_id == id
                    && run.id == request_id
                    && matches!(run.result.as_str(), "success" | "error" | "silent")
            })
        };
        return Ok((accepted || run_ok).then(|| (id.to_owned(), request_id.to_owned())));
    }
    let events = ports.events(bot_id)?;
    let Some(event) = events.into_iter().find(|e| e.id == id && e.bot_id == bot_id && !e.deleted) else {
        return Ok(None);
    };
    if stored_origin.is_some_and(|h| h.kind == "event") {
        return Ok(Some((id.to_owned(), request_id.to_owned())));
    }
    if event.running_request_ids.iter().any(|r| r == request_id) {
        return Ok(Some((id.to_owned(), request_id.to_owned())));
    }
    let run_ok = ports.run(id, request_id)?.is_some_and(|run| {
        run.task_id == id && run.id == request_id && matches!(run.result.as_str(), "success" | "error" | "silent")
    });
    Ok(run_ok.then(|| (id.to_owned(), request_id.to_owned())))
}

/// Input to [`BotRoutineOriginSender::send`].
#[derive(Debug, Clone)]
pub struct BotRoutineSendInput {
    /// Prompt text.
    pub text: String,
    /// Request id.
    pub request_id: String,
    /// Optional routine origin to verify and issue.
    pub routine_origin: Option<BotRoutineInputOrigin>,
    /// Optional retry-of id.
    pub retry_of: Option<String>,
}

/// Verified payload forwarded to the session runtime.
#[derive(Debug, Clone)]
pub struct VerifiedRoutineSendPayload {
    /// Prompt text.
    pub text: String,
    /// Request id.
    pub request_id: String,
    /// Host-issued routine origin (if routine input).
    pub issued_origin: Option<IssuedBotRoutineInputOrigin>,
}

/// Production executor adapter that verifies and issues private host routine tokens.
pub struct BotRoutineOriginSender<'a> {
    ports: &'a dyn RoutineOriginLookupPorts,
    send: &'a dyn Fn(&str, VerifiedRoutineSendPayload) -> Result<u64, String>,
}

/// Construct a [`BotRoutineOriginSender`].
pub fn create_bot_routine_origin_sender<'a>(
    ports: &'a dyn RoutineOriginLookupPorts,
    send: &'a dyn Fn(&str, VerifiedRoutineSendPayload) -> Result<u64, String>,
) -> BotRoutineOriginSender<'a> {
    BotRoutineOriginSender { ports, send }
}

impl<'a> BotRoutineOriginSender<'a> {
    /// Verify `input` and forward an issued routine origin to the session runtime.
    pub fn send(&self, bot_id: &str, input: BotRoutineSendInput) -> Result<u64, String> {
        let Some(origin) = input.routine_origin else {
            if input.retry_of.is_some() {
                return Err("This input has no verified routine occurrence.".to_owned());
            }
            return (self.send)(
                bot_id,
                VerifiedRoutineSendPayload { text: input.text, request_id: input.request_id, issued_origin: None },
            );
        };
        if origin.bot_id != bot_id
            || origin.run_id != input.request_id
            || create_bot_open_work_routine_origin(self.ports, bot_id, &input.request_id, Some(&origin))?.is_none()
        {
            return Err("This input is not an accepted Bot routine.".to_owned());
        }
        if origin.kind != "retry" && input.retry_of.is_some() {
            return Err("This input is not a verified retry of an accepted Bot routine.".to_owned());
        }
        (self.send)(
            bot_id,
            VerifiedRoutineSendPayload {
                text: input.text,
                request_id: input.request_id,
                issued_origin: Some(issue_bot_routine_input_origin(origin)),
            },
        )
    }
}
