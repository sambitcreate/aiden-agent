//! The tools a durable Bot plans its own work with: `routines`, `await_event`, `routine_no_update`,
//! `routine_notes` and `wake_up` (`currentTools` and `checkPolicy` in `bot-durable.ts:405-570`).

use std::collections::HashSet;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, ToolUpdates};
use aiden_bot_runtime::bot_proactive_tools::{
    BotAwaitEventToolDeps, bot_await_event_candidate, routine_no_update_candidate,
};
use aiden_bot_runtime::bot_routines_tool::{
    BotRoutinesDirectPolicy, BotRoutinesToolDeps, bot_routines_candidate_with_direct,
};
use aiden_bot_runtime::durable_harness::EntryRecord;
use aiden_bot_runtime::error::{BotError, BotSignal};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate, to_aiden, to_aiden_object};
use aiden_bots::ingress::{bot_ingress_allows_tool, bot_ingress_refusal};
use aiden_bots::proactive::{BOT_AWAIT_EVENT_TOOL_NAME, BOT_ROUTINE_NO_UPDATE_TOOL_NAME};
use aiden_bots::routine_notes::{ROUTINE_NOTES_TOOL_NAME, routine_notes_tool_declaration};
use aiden_bots::system_prompt::BOT_ROUTINES_TOOL_NAME;
use aiden_bots::wake_ups::{BOT_WAKE_UP_TOOL_NAME, execute_wake_up_tool, wake_up_tool_declaration};
use aiden_pi_ai::{Content, Tool};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{CliBots, CliRoutineHost};
use crate::bot_routines_proactive::routine_task_id_from_request;
use crate::bot_sessions::{BotInput, display_entry};
use crate::serve_lifetime::read_json;

/// One turn's planning tools.
#[derive(Clone)]
pub(in crate::serve_startup) struct BotTurnRoutineTools {
    host: Arc<CliRoutineHost>,
    bot_id: String,
    submission_id: String,
    request_id: Option<String>,
    /// What this turn's model is offered. Every call checks again.
    offered: HashSet<String>,
}

fn declaration(tool: &dyn AgentTool) -> Tool {
    Tool {
        name: tool.name().to_owned(),
        description: tool.description().to_owned(),
        parameters: tool.parameters().clone(),
        constrained_sampling: None,
    }
}

impl CliBots {
    /// The planning tools of the turn that answers `input`. None before the scheduler is attached.
    pub(in crate::serve_startup) fn turn_routine_tools(
        &self,
        bot_id: &str,
        input: &BotInput,
    ) -> Option<BotTurnRoutineTools> {
        let host = self.routine_host()?;
        let schedules = self.may_schedule(bot_id);
        let wakes = schedules && self.wakes_itself(bot_id);
        let names = [
            (ROUTINE_NOTES_TOOL_NAME, true),
            (BOT_ROUTINE_NO_UPDATE_TOOL_NAME, true),
            (BOT_AWAIT_EVENT_TOOL_NAME, true),
            (BOT_ROUTINES_TOOL_NAME, schedules),
            (BOT_WAKE_UP_TOOL_NAME, wakes),
        ];
        Some(BotTurnRoutineTools {
            host,
            bot_id: bot_id.to_owned(),
            submission_id: input.submission_id.clone(),
            request_id: input.request_id.clone(),
            offered: names.into_iter().filter(|(_, on)| *on).map(|(name, _)| name.to_owned()).collect(),
        })
    }

    /// Whether the person lets this Bot plan routines, read now.
    pub(in crate::serve_startup) fn may_schedule(&self, bot_id: &str) -> bool {
        let settings = read_json::<Value>(&self.agent_dir.join("aiden.json")).ok().flatten().unwrap_or_default();
        if settings["scheduledTasksEnabled"].as_bool() == Some(false) {
            return false;
        }
        let Ok(grant) = self.verify_bot_authority(bot_id) else { return false };
        if let Some(granted) = grant["schedules"].as_bool() {
            return granted;
        }
        let Ok(policy) = self.capability_store.get_bot_policy(bot_id) else { return false };
        let Some(custom) = policy.custom else {
            // Access narrowed with `bots access` grants only what it names.
            return policy.access_mode == "full" && !super::super::is_explicit_grant(&grant);
        };
        let binding = self.capability_store.get_bot_binding(bot_id).ok().flatten();
        binding.is_some_and(|binding| {
            let mut options = binding.other_capabilities.iter();
            options.any(|item| item.kind == "schedules" && custom.other_capability_ids.contains(&item.option.id))
        })
    }

    fn wakes_itself(&self, bot_id: &str) -> bool {
        self.bot_store.wake_up_generation(bot_id).is_ok_and(|generation| generation.is_some())
    }
}

impl BotTurnRoutineTools {
    /// Whether `name` is one of these tools, offered or not.
    pub(in crate::serve_startup) fn owns(name: &str) -> bool {
        [
            ROUTINE_NOTES_TOOL_NAME,
            BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
            BOT_AWAIT_EVENT_TOOL_NAME,
            BOT_ROUTINES_TOOL_NAME,
            BOT_WAKE_UP_TOOL_NAME,
        ]
        .contains(&name)
    }

    pub(in crate::serve_startup) fn names(&self) -> HashSet<String> {
        self.offered.clone()
    }

    fn candidate(&self, name: &str) -> Option<BotToolCandidate> {
        let bot_id = self.bot_id.as_str();
        match name {
            BOT_ROUTINE_NO_UPDATE_TOOL_NAME => Some(routine_no_update_candidate(bot_id, self.host.no_update.clone())),
            BOT_AWAIT_EVENT_TOOL_NAME => {
                let deps = BotAwaitEventToolDeps::standard(bot_id, self.host.waits.clone());
                Some(bot_await_event_candidate(bot_id, deps))
            }
            BOT_ROUTINES_TOOL_NAME => {
                let deps = BotRoutinesToolDeps {
                    routines: self.host.routines.clone(),
                    proposals: self.host.proposals.clone(),
                    event_routines: None,
                };
                Some(bot_routines_candidate_with_direct(bot_id, deps, BotRoutinesDirectPolicy::standard(bot_id)))
            }
            _ => None,
        }
    }

    /// The connector reads the person approved for the routine `task_id`, as they stand now.
    pub(in crate::serve_startup) async fn approved_reads(&self, task_id: &str) -> Option<Vec<String>> {
        let (routines, bot_id, task_id) = (self.host.routines.clone(), self.bot_id.clone(), task_id.to_owned());
        super::blocking(move || Ok(routines.approved_read_actions(&bot_id, &task_id))).await.ok().flatten()
    }

    /// What the model is told about each offered tool.
    pub(in crate::serve_startup) fn declarations(&self) -> Vec<Tool> {
        let mut tools = Vec::new();
        let notes = routine_notes_tool_declaration();
        tools.push(Tool {
            name: ROUTINE_NOTES_TOOL_NAME.to_owned(),
            description: notes["description"].as_str().unwrap_or_default().to_owned(),
            parameters: to_aiden(&notes["parameters"]),
            constrained_sampling: None,
        });
        for name in [BOT_ROUTINE_NO_UPDATE_TOOL_NAME, BOT_AWAIT_EVENT_TOOL_NAME, BOT_ROUTINES_TOOL_NAME] {
            tools.extend(self.candidate(name).map(|candidate| declaration(candidate.tool.as_ref())));
        }
        let wake_up = wake_up_tool_declaration();
        tools.push(Tool {
            name: wake_up.name,
            description: wake_up.description,
            parameters: to_aiden(&wake_up.parameters),
            constrained_sampling: None,
        });
        tools.retain(|tool| self.offered.contains(&tool.name));
        tools
    }

    /// Why this turn may not use `name` now (`checkPolicy`).
    fn refusal(&self, bots: &CliBots, name: &str) -> Option<String> {
        if bots.sessions.is_closed(&self.bot_id) {
            return Some("This Bot no longer exists.".to_owned());
        }
        let input = [self.request_id.as_deref()];
        let allowed = bot_ingress_allows_tool(name, &input);
        match name {
            BOT_ROUTINES_TOOL_NAME => {
                (!allowed || !bots.may_schedule(&self.bot_id)).then(|| "Schedules are off for this Bot.".to_owned())
            }
            BOT_WAKE_UP_TOOL_NAME => {
                let on = allowed && bots.may_schedule(&self.bot_id) && bots.wakes_itself(&self.bot_id);
                (!on).then(|| "Wake-ups are off for this Bot turn.".to_owned())
            }
            _ => (!allowed).then(|| bot_ingress_refusal(name, &input)),
        }
    }

    /// Why this turn may not use `name` now.
    pub(in crate::serve_startup) fn refuses(&self, name: &str) -> Result<Option<String>, String> {
        let bots = self.host.bots.upgrade().ok_or("Aiden is stopping.")?;
        Ok(self.refusal(&bots, name))
    }

    /// Runs one call. The answer, and whether it is an error.
    pub(in crate::serve_startup) async fn call(
        &self,
        call_id: &str,
        name: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<(String, bool), String> {
        let bots = self.host.bots.upgrade().ok_or("Aiden is stopping.")?;
        if let Some(refusal) = self.refusal(&bots, name) {
            return Ok((refusal, true));
        }
        let (tools, call_id, name, args) = (self.clone(), call_id.to_owned(), name.to_owned(), args.clone());
        let signal = BotSignal::new();
        let watched = signal.clone();
        let cancel = cancel.clone();
        let watch = tokio::spawn(async move {
            cancel.cancelled().await;
            watched.abort("Bot turn interrupted.");
        });
        let ran = tokio::task::spawn_blocking(move || tools.call_now(&bots, &call_id, &name, args, signal)).await;
        watch.abort();
        ran.map_err(|error| error.to_string())
    }

    fn call_now(&self, bots: &CliBots, call_id: &str, name: &str, args: Value, signal: BotSignal) -> (String, bool) {
        let answer = match name {
            ROUTINE_NOTES_TOOL_NAME => {
                let task_id = self.request_id.as_deref().and_then(routine_task_id_from_request);
                self.host.notes.execute_tool(&self.bot_id, task_id, &args).map(|answer| (answer.to_string(), false))
            }
            BOT_WAKE_UP_TOOL_NAME => {
                let show = |kind: &str, data| self.show_card(bots, kind, data);
                execute_wake_up_tool(&self.bot_id, &self.host.wake_ups, &args, show)
                    .map(|answer| (answer.body.to_string(), answer.is_error))
            }
            _ => self.call_candidate(bots, call_id, name, args, signal),
        };
        answer.unwrap_or_else(|error| (error, true))
    }

    fn call_candidate(
        &self,
        bots: &CliBots,
        call_id: &str,
        name: &str,
        args: Value,
        signal: BotSignal,
    ) -> Result<(String, bool), String> {
        let candidate = self.candidate(name).ok_or("This Bot tool is no longer available.")?;
        let mut call = BotToolCall::new(call_id, signal);
        let (request_id, submission_id) = (self.request_id.clone(), self.submission_id.clone());
        // Only the model's own inputs have a request id; a message sent without one is the person's.
        let sender = request_id.unwrap_or(submission_id);
        // Never an entry's id: one outside read then counts for the rest of the conversation, as on
        // the desktop.
        let input_id = format!("input:{sender}");
        call.run_request_ids = Some(Arc::new(move || Ok(vec![Some(sender.clone())])));
        call.run_input_ids = Some(Arc::new(move || Ok(vec![input_id.clone()])));
        let (tools, host_bots) = (self.clone(), self.host.bots.clone());
        call.append_entry = Some(Arc::new(move |kind, data| {
            let bots = host_bots.upgrade().ok_or_else(|| BotError::new("Aiden is stopping."))?;
            tools.show_card(&bots, kind, data).map_err(BotError::new)
        }));
        let (sessions, bot_id) = (bots.sessions.clone(), self.bot_id.clone());
        let read = move || -> Result<Vec<EntryRecord>, BotError> {
            sessions.read(&bot_id, |session| session.records(&bot_id)).map_err(BotError::new)
        };
        let read_all = read.clone();
        call.full_entries = Some(Arc::new(read_all));
        call.entries = Some(Arc::new(move || {
            let entries = read()?.into_iter();
            Ok(entries.map(|entry| (entry.kind, entry.data.unwrap_or(Value::Null))).collect())
        }));
        let tool = candidate.bind_call(call);
        let ran = tool.execute(call_id, to_aiden_object(args), CancelSignal::new(), ToolUpdates::new());
        let result = self.host.runtime.block_on(ran).map_err(|failure| failure.0)?;
        let texts = result.content.iter().filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        });
        Ok((texts.collect::<Vec<_>>().join("\n"), result.is_error == Some(true)))
    }

    /// Adds a card to this turn. A turn that was stopped adds nothing.
    fn show_card(&self, bots: &CliBots, kind: &str, data: Value) -> Result<(), String> {
        let entry = display_entry(kind, data, bots.clock.now_ms());
        let shown =
            bots.sessions.update(&self.bot_id, |session| Ok::<_, String>(session.write(&self.submission_id, entry)))?;
        bots.sessions.emit(&self.bot_id);
        if shown { Ok(()) } else { Err("Bot turn interrupted.".to_owned()) }
    }
}
