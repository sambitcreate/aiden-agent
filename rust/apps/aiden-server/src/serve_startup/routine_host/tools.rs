//! The tools a durable Bot plans its own work with: `routines`, `await_event`, `routine_no_update`,
//! `routine_notes` and `wake_up` (`currentTools` in `packages/cli/src/bot-durable.ts:405-570`). What a
//! call must pass first is in `check_bot_tool`.

use std::sync::Arc;

use aiden_bot_runtime::bot_host_tools::{HostTool, Outcome, failed, off_thread};
use aiden_bot_runtime::bot_proactive_tools::{
    BotAwaitEventToolDeps, bot_await_event_candidate, routine_no_update_candidate,
};
use aiden_bot_runtime::bot_routines_tool::{
    BotRoutinesDirectPolicy, BotRoutinesToolDeps, bot_routines_candidate_with_direct,
};
use aiden_bot_runtime::tools::{
    BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, error_tool_result, text_result, to_aiden,
};
use aiden_bots::routine_notes::{ROUTINE_NOTES_TOOL_NAME, routine_notes_tool_declaration};
use aiden_bots::wake_ups::{execute_wake_up_tool, wake_up_tool_declaration};
use serde_json::Value;

use super::super::bot_turn_tools::single_routine;
use super::{CliBots, CliRoutineHost};
use crate::serve_lifetime::read_json;

/// Does what a planning tool was asked. The answer, and whether it is an error.
type Plan = fn(&CliRoutineHost, &str, &BotToolCall, &Value) -> Result<(String, bool), String>;

/// A planning tool that runs off the async threads.
fn planner(
    host: &Arc<CliRoutineHost>,
    bot_id: &str,
    (name, description, parameters): (&str, &str, &Value),
    run: Plan,
) -> BotToolCandidate {
    let shape =
        HostTool::declared(name, name, description, to_aiden(parameters), "This tool needs a Bot conversation.");
    let (host, bot_id) = (Arc::clone(host), bot_id.to_owned());
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Unsafe), move |call| {
        let (host, bot_id) = (Arc::clone(&host), bot_id.clone());
        shape.running(move |_, arguments, _| -> std::pin::Pin<Box<dyn Future<Output = Outcome> + Send>> {
            let (host, bot_id, call) = (Arc::clone(&host), bot_id.clone(), call.clone());
            Box::pin(async move {
                let args = arguments_to_serde(&arguments);
                if call.signal.aborted() {
                    return Err(failed("Bot turn interrupted."));
                }
                let (text, is_error) = off_thread(move || run(&host, &bot_id, &call, &args)).await?;
                Ok(if is_error { error_tool_result(text, Value::Null) } else { text_result(text) })
            })
        })
    })
}

fn keep_notes(host: &CliRoutineHost, bot_id: &str, call: &BotToolCall, args: &Value) -> Result<(String, bool), String> {
    let request_ids = call.request_ids().map_err(|error| error.to_string())?;
    let answer = host.notes.execute_tool(bot_id, single_routine(&request_ids), args)?;
    Ok((answer.to_string(), false))
}

fn wake_up(host: &CliRoutineHost, bot_id: &str, call: &BotToolCall, args: &Value) -> Result<(String, bool), String> {
    let show = |kind: &str, data| match &call.append_entry {
        Some(append) => append(kind, data).map_err(|error| error.to_string()),
        None => Err("This tool needs a Bot conversation.".to_owned()),
    };
    let answer = execute_wake_up_tool(bot_id, &host.wake_ups, args, show)?;
    Ok((answer.body.to_string(), answer.is_error))
}

impl CliBots {
    /// The planning tools `bot_id` is offered now. None before the scheduler is attached.
    pub(in crate::serve_startup) fn planning_tools(&self, bot_id: &str) -> Vec<BotToolCandidate> {
        let Some(host) = self.routine_host() else { return Vec::new() };
        let notes = routine_notes_tool_declaration();
        let told = notes["description"].as_str().unwrap_or_default();
        let mut tools = vec![
            planner(&host, bot_id, (ROUTINE_NOTES_TOOL_NAME, told, &notes["parameters"]), keep_notes),
            routine_no_update_candidate(bot_id, host.no_update.clone()),
            bot_await_event_candidate(bot_id, BotAwaitEventToolDeps::standard(bot_id, host.waits.clone())),
        ];
        if self.may_schedule(bot_id) {
            let deps = BotRoutinesToolDeps {
                routines: host.routines.clone(),
                proposals: host.proposals.clone(),
                event_routines: None,
            };
            tools.push(bot_routines_candidate_with_direct(bot_id, deps, BotRoutinesDirectPolicy::standard(bot_id)));
            if self.wakes_itself(bot_id) {
                let told = wake_up_tool_declaration();
                tools.push(planner(&host, bot_id, (&told.name, &told.description, &told.parameters), wake_up));
            }
        }
        tools
    }

    /// Whether `bot_id` can plan routines now: the person lets it, and something runs them.
    pub(in crate::serve_startup) fn plans_routines(&self, bot_id: &str) -> bool {
        self.routine_host().is_some() && self.may_schedule(bot_id)
    }

    /// The connector reads the person approved for the routine `task_id`, as they stand now.
    pub(in crate::serve_startup) async fn approved_reads(&self, bot_id: &str, task_id: &str) -> Option<Vec<String>> {
        let (routines, bot_id) = (self.routine_host()?.routines.clone(), bot_id.to_owned());
        let task_id = task_id.to_owned();
        super::blocking(move || Ok(routines.approved_read_actions(&bot_id, &task_id))).await.ok().flatten()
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

    pub(in crate::serve_startup) fn wakes_itself(&self, bot_id: &str) -> bool {
        self.bot_store.wake_up_generation(bot_id).is_ok_and(|generation| generation.is_some())
    }
}
