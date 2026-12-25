//! The order lifecycle changes run in (`inTurn` in `host.ts`).
//!
//! Give, Assign, Reset and Delete take turns for one Bot and for one computer, in the order they
//! were asked for. Remove everything waits for all of them, and everything asked for after it waits
//! for it. A Bot's change that also needs a turn for its computer passes the epoch of the turn it
//! already holds: it then never waits for a Remove everything that is itself waiting for the Bot.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

use super::spawn_detached;

/// Settles when the turn it belongs to is over.
pub(super) type Gate = watch::Receiver<bool>;

pub(super) async fn passed(mut gate: Gate) {
    // A sender that is gone has nothing left to finish.
    let _ = gate.wait_for(|over| *over).await;
}

#[derive(Default)]
struct Inner {
    epoch: u64,
    next_id: u64,
    everything: Option<(u64, Gate)>,
    /// Turns by the epoch they were asked for in, then by Bot or computer.
    by_epoch: BTreeMap<u64, HashMap<String, (u64, Gate)>>,
}

#[derive(Clone, Default)]
pub(super) struct Turns(Arc<Mutex<Inner>>);

/// A turn being waited for or held; dropping it lets the next one in.
pub(super) struct Turn {
    turns: Turns,
    key: Option<String>,
    id: u64,
    pub(super) epoch: u64,
    /// What it still waits for. A turn given up on while waiting must not let the next one past
    /// the ones it was behind.
    waiting_for: Vec<Gate>,
    over: Option<watch::Sender<bool>>,
}

pub(super) fn bot_key(bot_id: &str) -> String {
    format!("bot:{bot_id}")
}

pub(super) fn vm_key(computer_id: &str) -> String {
    format!("vm:{computer_id}")
}

impl Turns {
    /// Take a turn for a Bot or a computer, inside the turn of `parent` if there is one.
    pub(super) async fn enter(&self, key: String, parent: Option<&Turn>) -> Turn {
        let turn = {
            let mut inner = self.0.lock().unwrap();
            let epoch = parent.map_or(inner.epoch, |turn| turn.epoch);
            let mut waiting_for = Vec::new();
            if parent.is_none() {
                waiting_for.extend(inner.everything.iter().map(|(_, gate)| gate.clone()));
            }
            let (over, gate) = watch::channel(false);
            let id = inner.next_id;
            inner.next_id += 1;
            let before = inner.by_epoch.entry(epoch).or_default().insert(key.clone(), (id, gate));
            waiting_for.extend(before.map(|(_, gate)| gate));
            Turn { turns: self.clone(), key: Some(key), id, epoch, waiting_for, over: Some(over) }
        };
        turn.begin().await
    }

    /// Take the turn that waits for every other and holds back every later one.
    pub(super) async fn enter_everything(&self) -> Turn {
        let turn = {
            let mut inner = self.0.lock().unwrap();
            let earlier = inner.epoch;
            inner.epoch += 1;
            let epoch = inner.epoch;
            let mut waiting_for: Vec<Gate> = inner.everything.iter().map(|(_, gate)| gate.clone()).collect();
            if let Some(turns) = inner.by_epoch.get(&earlier) {
                waiting_for.extend(turns.values().map(|(_, gate)| gate.clone()));
            }
            let (over, gate) = watch::channel(false);
            let id = inner.next_id;
            inner.next_id += 1;
            inner.everything = Some((id, gate));
            Turn { turns: self.clone(), key: None, id, epoch, waiting_for, over: Some(over) }
        };
        turn.begin().await
    }

    /// Whether a turn for `key` is held or waited for; `None` asks about Remove everything.
    pub(super) fn active(&self, key: Option<&str>) -> bool {
        let inner = self.0.lock().unwrap();
        match key {
            None => inner.everything.is_some(),
            Some(key) => inner.by_epoch.values().any(|turns| turns.contains_key(key)),
        }
    }

    /// Remove everything, while it is held or waited for.
    pub(super) fn everything(&self) -> Option<Gate> {
        self.0.lock().unwrap().everything.as_ref().map(|(_, gate)| gate.clone())
    }

    /// What a start of this Bot's computer waits for first (`startsHeld`).
    pub(super) fn holding(&self, bot_id: &str, computer_id: Option<&str>) -> Option<Gate> {
        let inner = self.0.lock().unwrap();
        let latest = |key: &str| inner.by_epoch.values().rev().find_map(|turns| turns.get(key));
        inner
            .everything
            .as_ref()
            .or_else(|| latest(&bot_key(bot_id)))
            .or_else(|| latest(&vm_key(computer_id?)))
            .map(|(_, gate)| gate.clone())
    }
}

impl Turn {
    async fn begin(mut self) -> Self {
        for gate in self.waiting_for.clone() {
            passed(gate).await;
        }
        self.waiting_for.clear();
        self
    }
}

/// Take the turn off the list, then let the ones behind it go.
fn finish(turns: &Turns, key: Option<&str>, id: u64, epoch: u64, over: &watch::Sender<bool>) {
    if let Ok(mut inner) = turns.0.lock() {
        match key {
            None => {
                if inner.everything.as_ref().is_some_and(|(current, _)| *current == id) {
                    inner.everything = None;
                }
            }
            Some(key) => {
                if let Some(turns) = inner.by_epoch.get_mut(&epoch) {
                    if turns.get(key).is_some_and(|(current, _)| *current == id) {
                        turns.remove(key);
                    }
                    if turns.is_empty() {
                        inner.by_epoch.remove(&epoch);
                    }
                }
            }
        }
    }
    let _ = over.send(true);
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(over) = self.over.take() else { return };
        let (turns, key, id, epoch) = (self.turns.clone(), self.key.take(), self.id, self.epoch);
        let waiting_for = std::mem::take(&mut self.waiting_for);
        if waiting_for.is_empty() {
            finish(&turns, key.as_deref(), id, epoch, &over);
        } else {
            spawn_detached(async move {
                for gate in waiting_for {
                    passed(gate).await;
                }
                finish(&turns, key.as_deref(), id, epoch, &over);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn is_waiting<T>(task: &tokio::task::JoinHandle<T>) -> bool {
        tokio::time::sleep(Duration::from_millis(5)).await;
        !task.is_finished()
    }

    #[tokio::test]
    async fn a_nested_turn_never_waits_for_a_remove_everything_that_waits_for_it() {
        let turns = Turns::default();
        let bot = turns.enter(bot_key("ada"), None).await;
        let everything = tokio::spawn({
            let turns = turns.clone();
            async move { turns.enter_everything().await }
        });
        assert!(is_waiting(&everything).await);
        let nested = turns.enter(vm_key("shared"), Some(&bot)).await;
        let later = tokio::spawn({
            let turns = turns.clone();
            async move { turns.enter(bot_key("bo"), None).await }
        });
        assert!(is_waiting(&later).await);
        drop(nested);
        drop(bot);
        let everything = everything.await.unwrap();
        assert!(is_waiting(&later).await);
        drop(everything);
        later.await.unwrap();
        assert!(!turns.active(None) && !turns.active(Some(&bot_key("ada"))));
    }

    #[tokio::test]
    async fn a_turn_given_up_on_while_waiting_does_not_let_the_next_one_jump_ahead() {
        let turns = Turns::default();
        let first = turns.enter(vm_key("shared"), None).await;
        let second = tokio::spawn({
            let turns = turns.clone();
            async move { turns.enter(vm_key("shared"), None).await }
        });
        assert!(is_waiting(&second).await);
        let third = tokio::spawn({
            let turns = turns.clone();
            async move { turns.enter(vm_key("shared"), None).await }
        });
        assert!(is_waiting(&third).await);
        second.abort();
        assert!(is_waiting(&third).await);
        drop(first);
        third.await.unwrap();
    }
}
