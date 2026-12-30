//! Holding a started chat's "done" until its background work has ended (`held` in
//! `child-chats.ts`): the chat stays running for its lead while a job, a helper, a notice or a
//! turn Aiden woke in it is still going, and its end is then told once, with the last of those
//! turns. In memory: nothing resumes after a quit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tokio::sync::broadcast;

use super::links::{ChatLink, ChatLinkRunEnd, ChatLinkStore};
use super::run_core::WatchEvent;
use super::service::{ChildChatRunEnded, OnChangedFn, OnRunEndedFn, person_took_over};
use super::work_ledger::{ChildChatWorkChange, ChildChatWorkLedger, host_run_end};
use crate::host_runs::{HostRunState, HostRunSummary};

/// Changes a waiting `wait` may miss before it looks at everything again.
const CHANGE_BACKLOG: usize = 64;

#[derive(Debug, Clone)]
pub(super) struct Held {
    lead_chat_id: String,
    /// The run whose end will be told: the lead's turn, then each turn Aiden woke after it.
    pub(super) run_id: String,
    /// The turn before `run_id`, which has ended.
    ended_run: Option<String>,
    taken_over: bool,
    /// `run_id` waits for the person.
    waiting: bool,
    /// New with every change, so a look at an older state decides nothing.
    version: u64,
    looking: bool,
}

#[derive(Default)]
struct State {
    held: HashMap<String, Held>,
    versions: u64,
}

impl State {
    fn next_version(&mut self) -> u64 {
        self.versions += 1;
        self.versions
    }
}

/// What a look at a held chat found.
enum Look {
    Attach(HostRunSummary),
    Busy,
    Ended {
        run_id: String,
        end: ChatLinkRunEnd,
    },
    /// The chat has no link to this lead any more.
    Gone,
}

pub(super) struct Settlement {
    pub(super) ledger: Option<ChildChatWorkLedger>,
    links: Arc<ChatLinkStore>,
    on_run_ended: Option<OnRunEndedFn>,
    on_changed: Option<OnChangedFn>,
    state: Mutex<State>,
    /// Ids of chats whose turn or background work changed.
    changes: broadcast::Sender<String>,
}

impl Settlement {
    pub(super) fn new(
        ledger: Option<ChildChatWorkLedger>,
        links: Arc<ChatLinkStore>,
        on_run_ended: Option<OnRunEndedFn>,
        on_changed: Option<OnChangedFn>,
    ) -> Arc<Self> {
        let this = Arc::new(Self {
            ledger,
            links,
            on_run_ended,
            on_changed,
            state: Mutex::default(),
            changes: broadcast::channel(CHANGE_BACKLOG).0,
        });
        if let Some(ledger) = &this.ledger {
            let weak: Weak<Self> = Arc::downgrade(&this);
            ledger.subscribe(Arc::new(move |change| {
                if let Some(this) = weak.upgrade() {
                    this.work_changed(&change);
                }
            }));
        }
        this
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn changed(&self, lead_chat_id: &str) {
        if let Some(on_changed) = &self.on_changed {
            on_changed(lead_chat_id);
        }
    }

    /// Hears the ids of chats that changed.
    pub(super) fn changes(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    /// Lets every `wait` on this chat look again.
    pub(super) fn wake(&self, chat_id: &str) {
        drop(self.changes.send(chat_id.to_owned()));
    }

    /// [`Self::wake`] as a stream watcher.
    pub(super) fn waker(self: &Arc<Self>, chat_id: &str) -> Arc<dyn Fn(WatchEvent) + Send + Sync> {
        let (this, chat_id) = (Arc::downgrade(self), chat_id.to_owned());
        Arc::new(move |_| {
            if let Some(this) = this.upgrade() {
                this.wake(&chat_id);
            }
        })
    }

    /// The run a held chat is at.
    pub(super) fn held_run(&self, chat_id: &str) -> Option<String> {
        self.state().held.get(chat_id).map(|held| held.run_id.clone())
    }

    /// A turn the lead started ended. A "done" is told once nothing is left to do in the chat; any
    /// other end, and a chat the person took over, at once.
    pub(super) fn turn_ended(self: &Arc<Self>, event: ChildChatRunEnded) {
        let link = self.links.get(&event.chat_id);
        let settled = self.ledger.is_none()
            || event.end != ChatLinkRunEnd::Done
            || link.is_none_or(|link| person_took_over(&link));
        if settled {
            self.tell(event);
            return;
        }
        {
            let mut state = self.state();
            let version = state.next_version();
            state.held.insert(
                event.chat_id.clone(),
                Held {
                    lead_chat_id: event.lead_chat_id,
                    run_id: event.run_id,
                    ended_run: None,
                    taken_over: false,
                    waiting: false,
                    version,
                    looking: false,
                },
            );
        }
        self.look_again(&event.chat_id);
    }

    fn tell(&self, event: ChildChatRunEnded) {
        self.wake(&event.chat_id);
        let lead_chat_id = event.lead_chat_id.clone();
        if let Some(on_run_ended) = &self.on_run_ended {
            on_run_ended(event);
        }
        self.changed(&lead_chat_id);
    }

    /// Lets go of the chat without telling its end: the lead stopped it, or sent to it again.
    pub(super) fn take(&self, chat_id: &str) -> Option<Held> {
        self.state().held.remove(chat_id)
    }

    /// What [`Self::take`] let go of holds again, since the stop or the new turn failed.
    pub(super) fn put_back(self: &Arc<Self>, chat_id: &str, held: Held) {
        self.state().held.insert(chat_id.to_owned(), Held { looking: false, ..held });
        self.look_again(chat_id);
    }

    /// The person wrote in the chat: the lead hears now that its turn ended, and follows no more of
    /// the chat's work.
    pub(super) fn person_took_over(self: &Arc<Self>, chat_id: &str) {
        if let Some(held) = self.state().held.get_mut(chat_id) {
            held.taken_over = true;
        }
        self.look_again(chat_id);
        self.wake(chat_id);
    }

    fn work_changed(self: &Arc<Self>, change: &ChildChatWorkChange) {
        let chat_id = change.chat_id();
        let mut tell_lead = None;
        if let ChildChatWorkChange::Run(run) = change
            && !run.state.is_terminal()
            && let Some(held) = self.state().held.get_mut(chat_id)
        {
            if run.run_id == held.run_id {
                let waiting = waits_for_person(run);
                if std::mem::replace(&mut held.waiting, waiting) != waiting {
                    tell_lead = Some(held.lead_chat_id.clone());
                }
            } else if !held.taken_over && held.ended_run.as_ref() != Some(&run.run_id) {
                held.attach(run);
                tell_lead = Some(held.lead_chat_id.clone());
            }
        }
        self.look_again(chat_id);
        self.wake(chat_id);
        if let Some(lead_chat_id) = tell_lead {
            self.changed(&lead_chat_id);
        }
    }

    /// Something changed: looks at a held chat again. One look runs per chat, and starts over when
    /// a change comes in meanwhile.
    fn look_again(self: &Arc<Self>, chat_id: &str) {
        let Some(ledger) = &self.ledger else { return };
        {
            let mut state = self.state();
            let version = state.next_version();
            let Some(held) = state.held.get_mut(chat_id) else { return };
            held.version = version;
            if std::mem::replace(&mut held.looking, true) {
                return;
            }
        }
        let (this, ledger, chat_id) = (Arc::downgrade(self), ledger.clone(), chat_id.to_owned());
        ledger.clone().spawn(async move {
            if let Some(this) = this.upgrade() {
                this.settle(&ledger, &chat_id).await;
            }
        });
    }

    async fn settle(&self, ledger: &ChildChatWorkLedger, chat_id: &str) {
        loop {
            let Some(held) = self.state().held.get(chat_id).cloned() else { return };
            let look = self.look(ledger, chat_id, &held).await;
            let event = {
                let mut state = self.state();
                let next = state.next_version();
                let Some(now) = state.held.get_mut(chat_id) else { return };
                if now.version != held.version {
                    continue;
                }
                match look {
                    Look::Busy => {
                        now.looking = false;
                        return;
                    }
                    Look::Attach(run) => {
                        now.attach(&run);
                        now.version = next;
                        None
                    }
                    Look::Gone => {
                        state.held.remove(chat_id);
                        drop(state);
                        self.wake(chat_id);
                        return;
                    }
                    Look::Ended { run_id, end } => {
                        state.held.remove(chat_id);
                        Some(ChildChatRunEnded {
                            lead_chat_id: held.lead_chat_id.clone(),
                            chat_id: chat_id.to_owned(),
                            run_id,
                            end,
                        })
                    }
                }
            };
            match event {
                Some(event) => return self.tell(event),
                None => self.changed(&held.lead_chat_id),
            }
        }
    }

    async fn look(&self, ledger: &ChildChatWorkLedger, chat_id: &str, held: &Held) -> Look {
        let Some(link) = self.links.get(chat_id).filter(|link| link.lead_chat_id == held.lead_chat_id) else {
            return Look::Gone;
        };
        let active = ledger.active_run(chat_id);
        if held.taken_over || person_took_over(&link) {
            // The person's own turn, or the one they wrote into, is not the lead's to hear of.
            let theirs = active.is_some_and(|run| run.run_id == held.run_id);
            let run_id = held.ended_run.clone().filter(|_| theirs).unwrap_or_else(|| held.run_id.clone());
            self.move_link(&link, held, &run_id).await;
            return Look::Ended { run_id, end: ChatLinkRunEnd::Done };
        }
        self.move_link(&link, held, &held.run_id).await;
        if let Some(run) = active {
            return if run.run_id == held.run_id { Look::Busy } else { Look::Attach(run) };
        }
        let woken_end = held
            .ended_run
            .as_ref()
            .and_then(|_| ledger.run_summary(&held.run_id))
            .filter(|run| run.chat_id == chat_id)
            .and_then(|run| host_run_end(run.state));
        if let Some(end) = woken_end.filter(|end| *end != ChatLinkRunEnd::Done) {
            return Look::Ended { run_id: held.run_id.clone(), end };
        }
        if ledger.has_blocking_work(chat_id).await {
            return Look::Busy;
        }
        Look::Ended { run_id: held.run_id.clone(), end: ChatLinkRunEnd::Done }
    }

    /// The link names the run whose end is told, unless the hold it was read from is gone.
    async fn move_link(&self, link: &ChatLink, held: &Held, run_id: &str) {
        if link.run_id.as_deref() == Some(run_id) {
            return;
        }
        let update = self.links.update(&link.child_chat_id, |draft| {
            if self.held_run(&link.child_chat_id).as_ref() == Some(&held.run_id) {
                draft.run_id = Some(run_id.to_owned());
            }
        });
        drop(update.await);
    }
}

impl Held {
    fn attach(&mut self, run: &HostRunSummary) {
        self.ended_run = Some(std::mem::replace(&mut self.run_id, run.run_id.clone()));
        self.waiting = waits_for_person(run);
    }
}

fn waits_for_person(run: &HostRunSummary) -> bool {
    matches!(run.state, HostRunState::NeedsApproval | HostRunState::NeedsInput)
}
