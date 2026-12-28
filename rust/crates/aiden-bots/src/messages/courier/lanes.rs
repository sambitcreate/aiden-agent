//! Who works on what: actions of one lane run one after the other, and lanes don't wait for each other
//! (`queue` and `run` in `main/services/bot-messages/courier.ts`, one worker per delivery).

use std::collections::VecDeque;

use super::{BotMessageTimer, CourierCore, CourierState};
use crate::messages::ledger::{BotMessageDelivery, BotMessageEffectKind};
use crate::messages::sessions::BotReplyOutcome;

/// What waits for its turn; TS runs these as promise callbacks.
pub(super) enum Action {
    /// Dispatch one delivery to its worker (a zero-delay timer).
    Launch(String, Lane),
    /// A delivery deadline passed.
    Deadline(String),
    /// Resume a parked worker.
    Resume { delivery_id: String, outcome: Option<BotReplyOutcome> },
    /// A session state change; wake the Bot's open rows.
    Wake(Option<String>),
    /// An approval prompt changed.
    ApprovalChange(String),
    /// A receipt watch settled.
    TaskSettled { receipt_id: String, task_id: String, settled: bool },
    /// Publish waiting notices for a delivery (a zero-delay timer).
    PublishWaiting(String),
}

/// Actions of one lane run one after the other. Lanes don't wait for each other, so a Bot that takes
/// long holds back only the deliveries it gets itself, and none of the deadlines.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Lane {
    /// The deliveries this Bot has to take next, in the order they were queued.
    Bot(String),
    /// A delivery whose Bot isn't known.
    Delivery(String),
    Deadline(String),
    Notices(String),
    Receipt(String),
    Approvals(String),
    Wake,
}

/// The Bot that has to take `row` next.
fn next_bot(row: &BotMessageDelivery) -> &str {
    let replies =
        row.effects.iter().any(|effect| effect.kind == BotMessageEffectKind::Reply && effect.acknowledged_at.is_none());
    if row.is_unfinished() && !replies { &row.to_bot_id } else { &row.from_bot_id }
}

impl CourierCore {
    /// Runs `action` after those before it in `lane`: here, or on the thread that runs that lane now.
    pub(super) fn act(&self, lane: Lane, action: Action) {
        if let Some(action) = self.line_up(&lane, action) {
            self.run(&lane, action);
        }
    }

    /// Puts `action` behind the others in `lane`, or gives it back when nothing runs there. The caller
    /// then has the lane, and must [`Self::run`] it.
    pub(super) fn line_up(&self, lane: &Lane, action: Action) -> Option<Action> {
        let mut state = self.lock();
        if let Some(waiting) = state.lanes.get_mut(lane) {
            waiting.push_back(action);
            return None;
        }
        state.lanes.insert(lane.clone(), VecDeque::new());
        Some(action)
    }

    pub(super) fn run(&self, lane: &Lane, first: Action) {
        let mut next = Some(first);
        while let Some(action) = next {
            self.run_action(action);
            let mut state = self.lock();
            next = state.lanes.get_mut(lane).and_then(VecDeque::pop_front);
            if next.is_none() {
                // With the lock held: the next action finds the lane free, and runs.
                state.lanes.remove(lane);
            }
        }
    }

    pub(super) fn queue(&self, id: &str) {
        let start = {
            let mut state = self.lock();
            if state.disposed {
                return;
            }
            if state.workers.contains_key(id) {
                state.dirty.insert(id.to_owned());
                return;
            }
            if state.ready.iter().any(|waiting| waiting == id) {
                return;
            }
            state.ready.push_back(id.to_owned());
            state.next_start += 1;
            let start = state.next_start;
            state.starts.insert(start, None);
            start
        };
        let core = self.weak.clone();
        let callback = Box::new(move || {
            if let Some(core) = core.upgrade() {
                core.start_next(start);
            }
        });
        let timer = (self.deps.set_timer)(callback, 0);
        self.keep_timer(timer, |state| state.starts.get_mut(&start));
    }

    /// Keeps `timer` in its slot. Without one it has fired or was cancelled while it was being set.
    pub(super) fn keep_timer(
        &self,
        timer: BotMessageTimer,
        slot: impl FnOnce(&mut CourierState) -> Option<&mut Option<BotMessageTimer>>,
    ) {
        let mut state = self.lock();
        let Some(slot) = slot(&mut state) else {
            drop(state);
            return timer();
        };
        *slot = Some(timer);
    }

    /// Hands the delivery that waits longest to its worker.
    fn start_next(&self, start: u64) {
        let order = self.order.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = {
            let mut state = self.lock();
            state.starts.remove(&start);
            state.ready.pop_front()
        };
        let Some(id) = next else { return };
        let lane = match self.deps.ledger.get(&id) {
            Ok(Some(row)) => Lane::Bot(next_bot(&row).to_owned()),
            // The worker reports it.
            Ok(None) | Err(_) => Lane::Delivery(id.clone()),
        };
        let first = self.line_up(&lane, Action::Launch(id, lane.clone()));
        drop(order);
        if let Some(action) = first {
            self.run(&lane, action);
        }
    }

    /// The lane of the worker `id` has, if it has one.
    pub(super) fn lane_of(&self, id: &str) -> Option<Lane> {
        self.lock().workers.get(id).map(|worker| worker.lane.clone())
    }
}
