//! A Bot at its spending limit: its sends and further requests are refused, and the routine it stopped
//! keeps the reason (`botSpending`, `botExecutionInputSpendingRefusal` and `botSpendingStop` in
//! `main/services/bot-runtime/bot-session-main.ts`).
//!
//! What a Bot's replies cost is counted by the dispatch ledger, once for each provider request, so nothing
//! is counted here: an answer read again after a relaunch costs nothing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bot_runtime::bot_session_service::BotSpendingRefusal;
use aiden_bots::bot_store::BotStore;
use aiden_bots::messages::roster::BotRosterSpendingError;
use aiden_bots::open_work::host_origin::bot_routine_task_id_of;
use aiden_limits::dispatch_ledger::DispatchErrorCode;
use aiden_limits::spending_core::SpendingOwner;

use crate::turns::generation::PiRuntime;

/// How many stopped requests are remembered (`SPENDING_STOPS_KEPT`).
const STOPS_KEPT: usize = 200;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why `owner` may not spend more, if so. Nothing is refused before the model runtime is there.
fn refusal(
    pi_runtime: &Mutex<Option<PiRuntime>>,
    owner: &SpendingOwner,
    name: Option<&str>,
) -> Result<Option<String>, BotRosterSpendingError> {
    let Some(pi) = locked(pi_runtime).clone() else { return Ok(None) };
    refusal_of(&pi, owner, name)
}

fn refusal_of(
    pi: &PiRuntime,
    owner: &SpendingOwner,
    name: Option<&str>,
) -> Result<Option<String>, BotRosterSpendingError> {
    let Some(bridge) = pi.usage_limit_bridge() else { return Ok(None) };
    bridge.limits.spending.refusal(owner, name).map_err(|error| match error.code {
        DispatchErrorCode::Uncertain => BotRosterSpendingError::Uncertain(error.message),
        _ => BotRosterSpendingError::Other(error.message),
    })
}

/// Whether other Bots may still message this one.
pub(super) fn roster_refusal(
    pi_runtime: &Mutex<Option<PiRuntime>>,
    bot_id: &str,
    name: &str,
) -> Result<Option<String>, BotRosterSpendingError> {
    refusal(pi_runtime, &SpendingOwner::bot(bot_id), Some(name))
}

/// The routine requests a spending limit stopped, and why.
#[derive(Default)]
pub struct BotSpendingStops(Mutex<VecDeque<(String, String)>>);

impl BotSpendingStops {
    fn keep(&self, request_ids: &[Option<String>], reason: &str) {
        let mut stops = locked(&self.0);
        for id in request_ids.iter().flatten() {
            stops.retain(|(kept, _)| kept != id);
            stops.push_back((id.clone(), reason.to_owned()));
        }
        while stops.len() > STOPS_KEPT {
            stops.pop_front();
        }
    }

    /// Why a spending limit stopped the run serving `request_id`.
    pub fn reason(&self, request_id: &str) -> Option<String> {
        locked(&self.0).iter().find(|(kept, _)| kept == request_id).map(|(_, reason)| reason.clone())
    }
}

/// A cost that is still unknown refuses nothing.
fn known(refused: Result<Option<String>, BotRosterSpendingError>) -> Result<Option<String>, String> {
    match refused {
        Ok(refused) => Ok(refused),
        Err(BotRosterSpendingError::Uncertain(_)) => Ok(None),
        Err(BotRosterSpendingError::Other(message)) => Err(message),
    }
}

/// The same check before each request of a Bot's tools, which its session doesn't see. The error says why
/// the request may not go out.
pub(super) fn tool_request(pi: &PiRuntime, owner: &SpendingOwner, name: Option<&str>) -> Result<(), String> {
    known(refusal_of(pi, owner, name))?.map_or(Ok(()), Err)
}

/// The session's check, before a message is taken and before every model request. A cost that is still
/// unknown refuses nothing here: the request's own reservation holds it and shows the card.
pub(super) fn session_refusal(
    pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    bots: Arc<BotStore>,
    stops: Arc<BotSpendingStops>,
) -> BotSpendingRefusal {
    Arc::new(move |bot_id: String, request_ids: Vec<Option<String>>| {
        let run = request_ids.iter().flatten().find_map(|id| bot_routine_task_id_of(id).map(|_| id.clone()));
        let owner = match run {
            Some(run) => SpendingOwner::bot_run(&bot_id, &run),
            None => SpendingOwner::bot(&bot_id),
        };
        let name = bots.get(&bot_id).ok().flatten().map(|bot| bot.name);
        let refused = known(refusal(&pi_runtime, &owner, name.as_deref()));
        if let Ok(Some(reason)) = &refused {
            stops.keep(&request_ids, reason);
        }
        Box::pin(std::future::ready(refused))
    })
}
