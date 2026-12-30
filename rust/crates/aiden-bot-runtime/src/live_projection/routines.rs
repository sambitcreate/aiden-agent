//! What a chat shows of the routines that run beside it: the ones that run now, and what each did
//! (`activeRoutines` and `routine_report` in `main/services/bot-runtime/live-projection.ts`).

use std::sync::{Arc, PoisonError};

use aiden_bots::scheduled_routines::BotRoutineReport;
use serde_json::{Map, Value};

use super::{Feed, ProjectionCore, SessionBotLiveEventBody, SessionBotLiveProjection};
use crate::bot_session_service::BotActiveRoutine;

/// The `notice` of the `aiden.bot-notice` entry a routine's report is saved in.
pub const ROUTINE_REPORT_NOTICE: &str = "routine_report";

/// The report a saved notice holds. None when a part of it is missing.
pub fn routine_report_of(data: &Map<String, Value>) -> Option<BotRoutineReport> {
    if data.get("notice")? != ROUTINE_REPORT_NOTICE {
        return None;
    }
    let text = |key: &str| data.get(key)?.as_str().map(str::to_owned);
    let at = data.get("at")?;
    let tools = data.get("unverifiedTools").and_then(Value::as_array).into_iter().flatten();
    Some(BotRoutineReport {
        routine_id: text("routineId")?,
        routine_name: text("routineName")?,
        run_id: text("runId")?,
        text: text("text")?,
        truncated: data.get("truncated") == Some(&Value::Bool(true)),
        unverified_tools: tools.filter_map(Value::as_str).map(str::to_owned).collect(),
        at: at.as_i64().or_else(|| at.as_f64().map(|at| at as i64))?,
    })
}

/// The warning under a report whose answer does not mention that these tools failed.
pub fn unverified_claim_line(tools: &[String]) -> Option<String> {
    (!tools.is_empty()).then(|| format!("Unverified claim: {} failed during this run.", tools.join(", ")))
}

impl ProjectionCore {
    pub(super) fn active_routines(&self, bot_id: &str) -> Vec<BotActiveRoutine> {
        self.active_routines.lock().unwrap_or_else(PoisonError::into_inner).get(bot_id).cloned().unwrap_or_default()
    }

    /// Levels `feed` with the routines that run now, in its turn: the last one told is the one shown.
    pub(super) fn sync_active_routines(self: &Arc<Self>, feed: &Arc<Feed>) {
        let (core, synced) = (Arc::clone(self), Arc::clone(feed));
        feed.enqueue_detached(Box::new(move || {
            Box::pin(async move {
                if synced.is_ended() {
                    return;
                }
                let active_routines = core.active_routines(&synced.bot_id);
                {
                    let mut state = synced.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.active_routines == active_routines {
                        return;
                    }
                    state.active_routines.clone_from(&active_routines);
                }
                core.emit(&synced, SessionBotLiveEventBody::ActiveRoutines { active_routines });
            })
        }));
    }
}

impl SessionBotLiveProjection {
    /// The routines of `bot_id` that run now, each in its own conversation (`setActiveRoutines`). A chat
    /// that opens later shows them too.
    pub fn set_active_routines(&self, bot_id: &str, active: &[BotActiveRoutine]) {
        {
            let mut known = self.core.active_routines.lock().unwrap_or_else(PoisonError::into_inner);
            if active.is_empty() {
                known.remove(bot_id);
            } else {
                known.insert(bot_id.to_owned(), active.to_vec());
            }
        }
        let feed = self.core.feeds.lock().unwrap_or_else(PoisonError::into_inner).get(bot_id).cloned();
        if let Some(feed) = feed {
            self.core.sync_active_routines(&feed);
        }
    }
}
