//! The Bot's `routines` tool (`createBotRoutinesTool` in `main/services/schedule-tool.ts` and
//! `routinesCandidate` in `main/services/bot-runtime/bot-tool-candidates.ts`), over the real
//! schedule, event-routine and proposal services.
//!
//! Creating, changing or deleting a routine is the person's job: `propose` and `revise` only show
//! an approval card, and `pause` only reduces activity.

use std::future::Future;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_routine_events::store::{BotEventRoutine, BotEventRoutineCreateInput, BotEventRoutineStore};
use aiden_bots::routine_proposals::{
    BOT_ROUTINE_PROPOSAL_REASON_LIMIT, BotRoutineProposalInput, BotRoutineProposalService, BotRoutineProposeResult,
    BotRoutineReviseResult, CreatedEventRoutineRef, CreatedRoutineRef, ProposalConversationEntry,
    ProposalEventRoutinesPort, ProposalScheduledRoutinesPort,
};
use aiden_bots::routine_trigger::format_bot_routine_trigger_label;
use aiden_bots::scheduled_routines::{BotRoutine, BotRoutineCreateInput, BotRoutineService};
use aiden_bots::system_prompt::bot_wake_source_lines;
use aiden_bots::types::BOT_ROUTINES_TOOL_NAME;
use aiden_json::Object;
use aiden_shared::bots::computer_noun::{local_computer_noun_str, runtime_computer_platform};
use serde_json::{Map, Value, json};

use crate::error::{BotError, BotResult};
use crate::tools::{
    BotCallAppend, BotCallEntries, BotToolCandidate, BotToolReplay, arguments_to_serde, text_result, to_aiden,
};

const INVALID_REQUEST: &str = "Invalid routine request.";
/// `BOT_ROUTINE_MAX_MONTH_DAY`.
const MAX_MONTH_DAY: u8 = 28;
const PROPOSAL_FIELDS: [&str; 6] = ["name", "schedule", "trigger", "prompt", "reason", "requested"];

/// The proposal service's view of a Bot's scheduled routines: the real routine service.
pub struct BotRoutineServicePort(pub BotRoutineService);

impl ProposalScheduledRoutinesPort for BotRoutineServicePort {
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        schedule: &Value,
        timezone: &str,
        source_proposal_id: &str,
    ) -> Result<CreatedRoutineRef, String> {
        let routine = self.0.create(BotRoutineCreateInput {
            bot_id: bot_id.to_owned(),
            name: name.to_owned(),
            schedule: serde_json::from_value(schedule.clone()).map_err(|error| error.to_string())?,
            prompt: prompt.to_owned(),
            timezone: Some(timezone.to_owned()),
            source_proposal_id: Some(source_proposal_id.to_owned()),
            wake_up: None,
            enabled: None,
        })?;
        Ok(CreatedRoutineRef { id: routine.id })
    }

    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String> {
        Ok(self.0.find_by_source_proposal(bot_id, proposal_id).map(|routine| CreatedRoutineRef { id: routine.id }))
    }
}

/// A Bot's event routines for the proposal service and the `routines` tool
/// (`eventRoutinesToolSource`): the real event routine store.
#[derive(Clone)]
pub struct BotEventRoutinesPort {
    store: BotEventRoutineStore,
    /// Re-arms the Bot's event sources after a change.
    changed: Arc<dyn Fn(&str) + Send + Sync>,
    runtime: tokio::runtime::Handle,
}

impl BotEventRoutinesPort {
    /// Wrap the store. Call inside the runtime that drives it.
    pub fn new(store: BotEventRoutineStore, changed: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self { store, changed, runtime: tokio::runtime::Handle::current() }
    }

    /// The proposal service is synchronous and the store is not. The wait runs on its own thread,
    /// so a caller that is itself on the runtime does not panic.
    fn wait<T: Send>(&self, work: impl Future<Output = Result<T, String>> + Send) -> Result<T, String> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| self.runtime.block_on(work))
                .join()
                .unwrap_or_else(|_| Err("The Bot's event routines could not be read.".to_owned()))
        })
    }

    async fn visible(&self, bot_id: &str) -> Result<Vec<BotEventRoutine>, String> {
        let mut routines = self.store.list(bot_id).await?;
        routines.retain(|routine| routine.connector.as_ref().and_then(|connector| connector.deleted_at).is_none());
        Ok(routines)
    }

    /// Turn one off; `None` when it is not this Bot's event routine.
    async fn pause(&self, bot_id: &str, routine_id: &str) -> Result<Option<Value>, String> {
        if !self.visible(bot_id).await?.iter().any(|routine| routine.id == routine_id) {
            return Ok(None);
        }
        let paused = self.store.pause(bot_id, routine_id).await?;
        (self.changed)(bot_id);
        Ok(Some(event_routine_summary(&paused)))
    }
}

impl ProposalEventRoutinesPort for BotEventRoutinesPort {
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        trigger: &Value,
        source_proposal_id: &str,
    ) -> Result<CreatedEventRoutineRef, String> {
        let input = BotEventRoutineCreateInput {
            id: None,
            name: name.to_owned(),
            prompt: prompt.to_owned(),
            trigger: trigger.clone(),
            enabled: None,
            connector: None,
            source_proposal_id: Some(source_proposal_id.to_owned()),
        };
        let created = self.wait(self.store.create(bot_id, input, None, None))?;
        Ok(CreatedEventRoutineRef { id: created.routine.id, token: created.token })
    }

    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String> {
        let found = self.wait(self.store.find_by_source_proposal(bot_id, proposal_id))?;
        Ok(found.map(|routine| CreatedRoutineRef { id: routine.id }))
    }

    fn count(&self, bot_id: &str) -> Result<usize, String> {
        Ok(self.wait(self.store.list(bot_id))?.len())
    }
}

/// What the Bot sees of an event routine: never its link or token hash. `kind` is there so the Bot
/// never mistakes one for a scheduled routine.
fn event_routine_summary(routine: &BotEventRoutine) -> Value {
    json!({
        "id": routine.id,
        "name": routine.name,
        "label": format_bot_routine_trigger_label(&routine.trigger),
        "enabled": routine.enabled,
        "kind": "event",
    })
}

fn routine_summary(routine: &BotRoutine) -> Value {
    json!({ "id": routine.id, "name": routine.name, "label": routine.label, "enabled": routine.enabled })
}

/// What the `routines` tool works over.
#[derive(Clone)]
pub struct BotRoutinesToolDeps {
    /// This Bot's scheduled routines.
    pub routines: BotRoutineService,
    /// The suggestion cards. The daily suggestion budget is this service's own.
    pub proposals: BotRoutineProposalService,
    /// This Bot's event routines; triggers are not offered without it.
    pub event_routines: Option<BotEventRoutinesPort>,
}

struct RoutinesTool {
    bot_id: String,
    deps: BotRoutinesToolDeps,
    /// The calling conversation. Without one, a suggestion has nowhere to show its card.
    conversation: Option<(BotCallAppend, BotCallEntries)>,
    description: String,
    parameters: aiden_json::Value,
}

impl RoutinesTool {
    fn new(
        bot_id: &str,
        deps: &BotRoutinesToolDeps,
        conversation: Option<(BotCallAppend, BotCallEntries)>,
    ) -> RoutinesTool {
        let triggers = deps.event_routines.is_some();
        Self {
            bot_id: bot_id.to_owned(),
            deps: deps.clone(),
            conversation,
            description: description(triggers),
            parameters: to_aiden(&parameters(triggers)),
        }
    }

    async fn run(&self, request: Value) -> BotResult<Value> {
        let Value::Object(mut fields) = request else {
            return Err(BotError::new(INVALID_REQUEST));
        };
        let action = fields.remove("action");
        match action.as_ref().and_then(Value::as_str) {
            Some("list") => {
                only(&fields, &[])?;
                self.list().await
            }
            Some("pause") => {
                only(&fields, &["id"])?;
                self.pause(required_text(&fields, "id")?).await
            }
            Some("propose") => {
                let input = self.proposal_input(fields)?;
                let proposed = self
                    .suggest(move |service, bot_id, append, entries| {
                        service.propose_with_ports(bot_id, input, append, entries)
                    })
                    .await?;
                Ok(match proposed {
                    BotRoutineProposeResult::Ok { proposal } => json!({
                        "ok": true,
                        "proposalId": proposal.proposal_id,
                        "message": "I've shown the person an Add routine card. Don't ask again unless they bring it up; to change it before they answer, use revise.",
                    }),
                    BotRoutineProposeResult::Err { code, error, until } => {
                        let mut refused = json!({ "ok": false, "code": code, "error": error });
                        if let Some(until) = until {
                            refused["until"] = json!(aiden_fs::time::iso_string(until));
                        }
                        refused
                    }
                })
            }
            Some("revise") => {
                let proposal_id = required_text(&fields, "proposalId")?;
                fields.remove("proposalId");
                let input = self.proposal_input(fields)?;
                let revised = self
                    .suggest(move |service, bot_id, append, entries| {
                        service.revise_with_ports(bot_id, &proposal_id, input, append, entries)
                    })
                    .await?;
                Ok(match revised {
                    BotRoutineReviseResult::Ok { proposal, .. } => json!({
                        "ok": true,
                        "proposalId": proposal.proposal_id,
                        "message": "I've replaced the card with the revised one. The person answers the new card.",
                    }),
                    BotRoutineReviseResult::Err { code, error } => json!({ "ok": false, "code": code, "error": error }),
                })
            }
            _ => Err(BotError::new(INVALID_REQUEST)),
        }
    }

    async fn list(&self) -> BotResult<Value> {
        let bot_id = self.bot_id.clone();
        let BotRoutinesToolDeps { routines, proposals, event_routines } = self.deps.clone();
        let events = match &event_routines {
            Some(source) => Some(source.visible(&bot_id).await.map_err(BotError::new)?),
            None => None,
        };
        off_runtime(move || {
            let mut answer = json!({
                "routines": routines.list(&bot_id).iter().map(routine_summary).collect::<Vec<_>>(),
                "pendingSuggestions": proposals
                    .pending(&bot_id)?
                    .into_iter()
                    .map(|card| json!({ "proposalId": card.proposal_id, "name": card.name, "label": card.label }))
                    .collect::<Vec<_>>(),
                "recentDecisions": proposals.recent_decisions(&bot_id)?,
            });
            if let Some(events) = events {
                answer["eventRoutines"] = events.iter().map(event_routine_summary).collect();
            }
            Ok(answer)
        })
        .await
    }

    async fn pause(&self, routine_id: String) -> BotResult<Value> {
        if let Some(events) = &self.deps.event_routines
            && let Some(paused) = events.pause(&self.bot_id, &routine_id).await.map_err(BotError::new)?
        {
            return Ok(json!({ "routine": paused }));
        }
        let (bot_id, routines) = (self.bot_id.clone(), self.deps.routines.clone());
        off_runtime(move || Ok(json!({ "routine": routine_summary(&routines.pause(&bot_id, &routine_id)?) }))).await
    }

    fn proposal_input(&self, mut fields: Map<String, Value>) -> BotResult<BotRoutineProposalInput> {
        only(&fields, &PROPOSAL_FIELDS)?;
        if self.deps.event_routines.is_none() && fields.contains_key("trigger") {
            return Err(BotError::new(INVALID_REQUEST));
        }
        let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(BotRoutineProposalInput {
            name: text("name"),
            prompt: text("prompt"),
            reason: fields.get("reason").map(|reason| match reason {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            }),
            requested: fields.get("requested") == Some(&Value::Bool(true)),
            host_follow_up: false,
            schedule: fields.remove("schedule"),
            trigger: fields.remove("trigger"),
        })
    }

    /// Runs a suggestion that writes and reads its cards through the calling conversation, never by
    /// reopening the Bot's session, which a pause closes while it waits for this call.
    async fn suggest<T: Send + 'static>(
        &self,
        work: impl FnOnce(
            &BotRoutineProposalService,
            &str,
            &dyn Fn(&str, Value) -> Result<(), String>,
            &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
        ) -> Result<T, String>
        + Send
        + 'static,
    ) -> BotResult<T> {
        let Some((append, entries)) = self.conversation.clone() else {
            return Err(BotError::new("Suggesting a routine needs a Bot conversation."));
        };
        let (bot_id, proposals) = (self.bot_id.clone(), self.deps.proposals.clone());
        off_runtime(move || {
            work(&proposals, &bot_id, &|kind, data| append(kind, data).map_err(|error| error.to_string()), &|| {
                let entries = entries().map_err(|error| error.to_string())?;
                Ok(entries.into_iter().map(|(kind, data)| ProposalConversationEntry { kind, data }).collect())
            })
        })
        .await
    }
}

/// The services lock and write files, so they never run on a runtime worker.
async fn off_runtime<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> BotResult<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(outcome) => outcome.map_err(BotError::new),
        Err(error) => Err(BotError::new(error.to_string())),
    }
}

/// Refuses a request that carries anything but `allowed`.
fn only(fields: &Map<String, Value>, allowed: &[&str]) -> BotResult<()> {
    if fields.keys().all(|key| allowed.contains(&key.as_str())) { Ok(()) } else { Err(BotError::new(INVALID_REQUEST)) }
}

fn required_text(fields: &Map<String, Value>, key: &str) -> BotResult<String> {
    match fields.get(key).and_then(Value::as_str) {
        Some(text) if !text.is_empty() => Ok(text.to_owned()),
        _ => Err(BotError::new(INVALID_REQUEST)),
    }
}

#[async_trait::async_trait]
impl AgentTool for RoutinesTool {
    fn name(&self) -> &str {
        BOT_ROUTINES_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Routines"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if cancel.is_cancelled() {
            return Err(ToolFailure("Scheduled task action was cancelled.".to_owned()));
        }
        let answer = self.run(arguments_to_serde(&arguments)).await.map_err(|error| ToolFailure(error.to_string()))?;
        Ok(text_result(answer.to_string()))
    }
}

fn description(triggers: bool) -> String {
    let what = if triggers { "a schedule or a trigger" } else { "a schedule" };
    format!(
        "This Bot's routines: future turns in this same conversation, at a time or when something happens. \
         Actions: list; propose (name, prompt, and {what}, optional reason) shows the person an Add routine card to approve or decline; \
         revise (proposalId from list or propose, plus the same fields) replaces a card that still waits for an answer, without taking another slot; \
         pause (id from list) turns a routine off. \
         When the person asks for a future wake-up, reminder, check-in, or recurring task, propose it directly. Suggest an unrequested routine only when it would clearly help and the person has not declined it. \
         list also returns pendingSuggestions (cards still waiting) and recentDecisions: what the person accepted or declined, with why when they said. Don't suggest something like a declined routine, and when a reason was wrong_time, a different time may fit. \
         A proposal is not added until the person accepts its card. You cannot create, change or delete routines yourself: the person does that in the Bot's profile.\n{}",
        bot_wake_source_lines().join("\n")
    )
}

fn parameters(triggers: bool) -> Value {
    let time = json!({
        "type": "string",
        "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$",
        "description": "Local 24-hour time, for example \"08:41\".",
    });
    let shape = |kind: &str, extra: &[(&str, Value)]| {
        let mut properties = json!({ "kind": { "const": kind, "type": "string" } });
        let mut required = vec!["kind"];
        for (name, schema) in extra {
            properties[*name] = schema.clone();
            required.push(name);
        }
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    };
    let schedule = json!({
        "description": "When the routine runs, in the person's local timezone.",
        "anyOf": [
            shape("once", &[("date", json!({ "type": "string", "description": "YYYY-MM-DD" })), ("time", time.clone())]),
            shape("daily", &[("time", time.clone())]),
            shape("weekdays", &[("time", time.clone())]),
            shape("weekly", &[
                ("days", json!({
                    "type": "array",
                    "items": { "type": "integer", "minimum": 0, "maximum": 6 },
                    "minItems": 1,
                    "maxItems": 7,
                    "description": "Days of the week, 0 = Sunday … 6 = Saturday.",
                })),
                ("time", time.clone()),
            ]),
            shape("monthly", &[
                ("day", json!({ "type": "integer", "minimum": 1, "maximum": MAX_MONTH_DAY })),
                ("time", time),
            ]),
        ],
    });
    let actions = ["list", "propose", "pause", "revise"].map(|action| json!({ "const": action, "type": "string" }));
    let mut properties = json!({
        "action": { "anyOf": actions },
        "id": { "type": "string", "description": "Exact routine id from list (pause)." },
        "proposalId": { "type": "string", "description": "Exact id of the waiting card to replace (revise)." },
        "name": { "type": "string", "description": "Short routine name, for example \"Weekly meal prep\"." },
        "schedule": schedule,
        "prompt": { "type": "string", "description": "What you should do each time the routine runs." },
        "reason": {
            "type": "string",
            "maxLength": BOT_ROUTINE_PROPOSAL_REASON_LIMIT,
            "description": "One line on why this would help them.",
        },
        "requested": {
            "type": "boolean",
            "description": "true only when the person asked for this routine in this conversation.",
        },
    });
    if triggers {
        // The proposal service checks a trigger in full; the schema only tells the model the shapes.
        properties["trigger"] = json!({
            "type": "object",
            "description": "What starts the routine, instead of a schedule.",
            "additionalProperties": true,
            "properties": {
                "kind": {
                    "type": "string",
                    "description": format!(
                        "\"file_change\" (a file in your folder changes), \"webhook\" (the routine gets its own link on this {}'s network) or \"watch\" (Aiden checks a page or a script on an interval and wakes you only when its output changes).",
                        local_computer_noun_str(runtime_computer_platform())
                    ),
                },
                "folder": { "type": "string", "description": "file_change: a folder relative to your folder, for example \"inbox\"." },
                "pattern": { "type": "string", "description": "file_change: optional file pattern, for example \"*.pdf\"." },
                "source": {
                    "type": "object",
                    "description": "watch: what to check.",
                    "additionalProperties": true,
                    "properties": {
                        "type": { "type": "string", "description": "\"url\" or \"script\"." },
                        "url": { "type": "string", "description": "url: an https address (http only for localhost), read with no sign-in and no redirects." },
                        "script": { "type": "string", "description": "script: a file relative to your folder, for example \"scripts/ci-status.sh\"." },
                    },
                    "required": ["type"],
                },
                "everyMinutes": { "type": "integer", "minimum": 5, "maximum": 1440, "description": "watch: minutes between checks, 5 to 1440." },
            },
            "required": ["kind"],
        });
    }
    json!({ "type": "object", "properties": properties, "required": ["action"], "additionalProperties": false })
}

/// The Bot's `routines` tool. A proposal's card is appended to the calling conversation, so it
/// shows exactly where the Bot suggested it (`routinesCandidate`).
pub fn bot_routines_candidate(bot_id: &str, deps: BotRoutinesToolDeps) -> BotToolCandidate {
    let tool = Arc::new(RoutinesTool::new(bot_id, &deps, None));
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(tool, Some(BotToolReplay::Unsafe), move |call| {
        Arc::new(RoutinesTool::new(&bot_id, &deps, call.append_entry.zip(call.entries)))
    })
}
