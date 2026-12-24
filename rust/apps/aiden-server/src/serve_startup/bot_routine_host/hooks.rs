//! The hooks a person set for a Bot's routines (`RoutineRun`, `RoutineFailed`).

use std::sync::Arc;

use aiden_bots::scheduled_routines::BotRoutineHookEvent;
use aiden_hooks::{HookDispatcher, HookEvent, HookPayload, bot_surface_hooks};
use serde_json::Value;

use super::CliBots;

/// Runs them in the Bot's folder. What they print goes to the server's log (bots.ts:791).
pub(super) fn routine_ran(bots: &CliBots, runtime: &tokio::runtime::Handle, ran: &BotRoutineHookEvent) {
    let Some(service) = bots.daemon_chats.hook_service() else { return };
    let Some(event) = HookEvent::parse(&ran.event) else { return };
    let text = |key: &str| ran.payload[key].as_str().unwrap_or_default().to_owned();
    let bot_id = text("bot_id");
    let mut payload = HookPayload::new(event, bot_id.clone(), ran.cwd.clone());
    if let Value::Object(fields) = &ran.payload {
        payload.extra = fields.clone().into_iter().collect();
    }
    let dispatcher: Arc<dyn HookDispatcher> = Arc::new(service.dispatcher().clone());
    let reported = bot_id.clone();
    let report = move |lines: Vec<String>| {
        for line in lines {
            let line = line.replace(['\r', '\n'], " ");
            let line: String = line.chars().take(500).collect();
            eprintln!("aiden: Bot {reported} routine hook: {line}");
        }
    };
    let hooks = bot_surface_hooks(&bot_id, &ran.cwd, Arc::new(move || Arc::clone(&dispatcher)), Some(Arc::new(report)));
    let _on_runtime = runtime.enter();
    hooks.observe(event, payload, Some(format!("{}:{}:{}", ran.event, text("routine_id"), text("run_id"))), None);
}
