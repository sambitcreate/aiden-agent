//! What outlives one turn's `computer` tool: captures, element facts and guest driver connections
//! (`createBotComputerToolState` in `computer-tool.ts`).

use aiden_computer_use::controller::{ComputerUseController, ControllerLifecycleState};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};

use super::elements::BotComputerElement;
use crate::control::BotComputerControlRegistry;

/// A capture space recorded by the newest capture (`BotComputerCaptureSpace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerCaptureSpace {
    pub width: u32,
    pub height: u32,
    pub framebuffer_width: u32,
    pub framebuffer_height: u32,
    pub epoch: u64,
    pub run: String,
    /// Another Bot changed the shared screen since.
    pub stale: bool,
}

/// The guest driver lane's element facts for one Bot (`BotComputerDriverFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerDriverFacts {
    pub run: String,
    pub epoch: u64,
    pub app: Option<String>,
    pub window_title: Option<String>,
    pub elements: Option<BTreeMap<u32, BotComputerElement>>,
    pub focused: Option<BotComputerElement>,
}

struct StateInner {
    captures: HashMap<String, BotComputerCaptureSpace>,
    epochs: HashMap<String, u64>,
    facts: HashMap<String, BotComputerDriverFacts>,
    controllers: HashMap<String, (String, Arc<ComputerUseController>)>,
}

/// What outlives one turn's tool object (`createBotComputerToolState`).
pub struct BotComputerToolState {
    inner: Mutex<StateInner>,
    unsubscribe: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BotComputerToolState {
    pub fn new(control: &BotComputerControlRegistry) -> Arc<Self> {
        let state = Arc::new(Self {
            inner: Mutex::new(StateInner {
                captures: HashMap::new(),
                epochs: HashMap::new(),
                facts: HashMap::new(),
                controllers: HashMap::new(),
            }),
            unsubscribe: Mutex::new(None),
        });
        let weak: Weak<Self> = Arc::downgrade(&state);
        let unsubscribe = control.on_change(move |bot_id| {
            if let Some(state) = weak.upgrade() {
                let mut inner = state.inner.lock().unwrap();
                let entry = inner.epochs.entry(bot_id.to_owned()).or_insert(0);
                *entry += 1;
            }
        });
        *state.unsubscribe.lock().unwrap() = Some(Box::new(unsubscribe));
        state
    }

    pub fn last_capture(&self, bot_id: &str) -> Option<BotComputerCaptureSpace> {
        self.inner.lock().unwrap().captures.get(bot_id).cloned()
    }

    pub fn set_capture(&self, bot_id: &str, space: BotComputerCaptureSpace) {
        self.inner.lock().unwrap().captures.insert(bot_id.to_owned(), space);
    }

    /// `actor` changed the screen of `vm_name`: every other Bot's capture of it is stale and its
    /// element numbers are gone, so nobody clicks where something used to be.
    pub fn note_vm_mutation(&self, vm_name: &str, actor: &str) {
        let on_vm = |run: &str| run.strip_prefix(vm_name).is_some_and(|rest| rest.starts_with('\0'));
        let mut inner = self.inner.lock().unwrap();
        for (bot_id, space) in &mut inner.captures {
            space.stale |= bot_id != actor && on_vm(&space.run);
        }
        inner.facts.retain(|bot_id, facts| bot_id == actor || !on_vm(&facts.run));
    }

    pub fn epoch(&self, bot_id: &str) -> u64 {
        self.inner.lock().unwrap().epochs.get(bot_id).copied().unwrap_or(0)
    }

    pub fn driver_facts(&self, bot_id: &str) -> Option<BotComputerDriverFacts> {
        let inner = self.inner.lock().unwrap();
        let epoch = inner.epochs.get(bot_id).copied().unwrap_or(0);
        inner.facts.get(bot_id).filter(|facts| facts.epoch == epoch).cloned()
    }

    pub fn set_driver_facts(&self, bot_id: &str, facts: Option<BotComputerDriverFacts>) {
        let mut inner = self.inner.lock().unwrap();
        match facts {
            Some(facts) => {
                inner.facts.insert(bot_id.to_owned(), facts);
            }
            None => {
                inner.facts.remove(bot_id);
            }
        }
    }

    /// The Bot's guest driver controller for this run and control epoch.
    pub fn driver_controller(
        &self,
        bot_id: &str,
        key: &str,
        open: impl FnOnce() -> Arc<ComputerUseController>,
    ) -> Arc<ComputerUseController> {
        let mut old: Option<Arc<ComputerUseController>> = None;
        let controller = {
            let mut inner = self.inner.lock().unwrap();
            let existing = inner.controllers.get(bot_id);
            let usable = existing.is_some_and(|(_, controller)| {
                !matches!(
                    controller.lifecycle_state(),
                    ControllerLifecycleState::Poisoned | ControllerLifecycleState::Closed
                )
            });
            if let Some((existing_key, existing)) = existing
                && existing_key == key
                && usable
            {
                return Arc::clone(existing);
            }
            if let Some((_, controller)) = inner.controllers.remove(bot_id) {
                old = Some(controller);
            }
            let controller = open();
            inner.controllers.insert(bot_id.to_owned(), (key.to_owned(), Arc::clone(&controller)));
            controller
        };
        if let Some(old) = old {
            tokio::spawn(async move {
                old.close().await;
            });
        }
        controller
    }

    pub fn forget(&self, bot_id: &str) {
        let controller = {
            let mut inner = self.inner.lock().unwrap();
            inner.captures.remove(bot_id);
            inner.facts.remove(bot_id);
            inner.controllers.remove(bot_id).map(|(_, controller)| controller)
        };
        if let Some(controller) = controller {
            tokio::spawn(async move {
                controller.close().await;
            });
        }
    }

    /// Closes every guest driver controller.
    pub async fn shutdown(&self) {
        let controllers: Vec<Arc<ComputerUseController>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.controllers.drain().map(|(_, (_, controller))| controller).collect()
        };
        for controller in controllers {
            controller.close().await;
        }
    }
}
