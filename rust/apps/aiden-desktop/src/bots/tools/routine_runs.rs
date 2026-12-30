//! The stuck-run watchdog's view of routines that run in their own conversations, beside the Bot's chat.

use std::sync::{Arc, Weak};

use aiden_bot_runtime::bot_session_service::{BotActiveRoutine, BotSessionService};
use aiden_bot_runtime::harness_host::SessionSlot;
use tokio::sync::broadcast::error::RecvError;

use super::{ActiveBotRun, DesktopBotServices, locked};

impl DesktopBotServices {
    /// `bot_id`'s routines that run now have changed.
    pub fn routines_changed(self: &Arc<Self>, bot_id: &str, active: &[BotActiveRoutine], sessions: &BotSessionService) {
        let runs = active.iter().map(|run| (SessionSlot::of(bot_id, Some(&run.routine_id)), run));
        let runs: Vec<_> = runs.collect();
        let over: Vec<SessionSlot> = {
            let watched = locked(&self.active_runs);
            let own = watched.keys().filter(|slot| !slot.is_main() && slot.bot_id() == bot_id);
            own.filter(|slot| !runs.iter().any(|(running, _)| running == *slot)).cloned().collect()
        };
        for slot in over {
            self.end_run(&slot);
        }
        for (slot, run) in runs {
            let watched = ActiveBotRun {
                submission_id: run.submission_id.clone(),
                last_progress_at: self.clock.now_ms(),
                // Only a routine's own prompts go there, so nobody else waits for this turn.
                quiet: Some(true),
                ..ActiveBotRun::default()
            };
            {
                let mut runs = locked(&self.active_runs);
                if runs.get(&slot).is_some_and(|current| current.submission_id == run.submission_id) {
                    continue;
                }
                runs.insert(slot.clone(), watched);
            }
            self.run_watchdog.note_run_started();
            let follow = follow(Arc::downgrade(self), sessions.clone(), slot, run.submission_id.clone());
            drop(super::super::peers::runtime_handle().spawn(follow));
        }
    }

    fn is_watched(&self, slot: &SessionSlot, submission_id: &str) -> bool {
        locked(&self.active_runs).get(slot).is_some_and(|run| run.submission_id == submission_id)
    }
}

/// Every change in the routine's conversation is progress, until its run is over.
async fn follow(
    services: Weak<DesktopBotServices>,
    sessions: BotSessionService,
    slot: SessionSlot,
    submission_id: String,
) {
    let changes = sessions.conversation_in(&slot).await.map(|conversation| conversation.changes());
    drop(sessions);
    let mut changes = match changes {
        Ok(changes) => changes,
        Err(error) => {
            // What can't be seen must never look stuck.
            if let Some(services) = services.upgrade()
                && let Some(run) = locked(&services.active_runs).get_mut(&slot)
            {
                run.unobserved = true;
            }
            eprintln!("aiden-desktop: Bot {} routine watch did not start: {error}", slot.bot_id());
            return;
        }
    };
    loop {
        if matches!(changes.recv().await, Err(RecvError::Closed)) {
            return;
        }
        let Some(services) = services.upgrade().filter(|services| services.is_watched(&slot, &submission_id)) else {
            return;
        };
        services.note_bot_run_progress(&slot);
    }
}
