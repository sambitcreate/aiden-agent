//! Shared doubles for the draft ports (no TS counterpart).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use aiden_core::{FakeClock, IdSource, SequentialIds};
use aiden_shell_core::drafts::{ChatDraftHost, ChatDrafts};
use aiden_shell_core::storage::{KeyValueStorage, MemoryStorage};

/// The composer draft store and design element chip store a draft touches.
#[derive(Debug, Default)]
pub struct HostState {
    pub composer_text: BTreeMap<String, String>,
    pub design_chips: BTreeMap<String, Vec<String>>,
    pub discarded_composers: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RecordingHost(pub Rc<RefCell<HostState>>);

impl ChatDraftHost for RecordingHost {
    fn discard_composer_draft(&self, id: &str) {
        let mut state = self.0.borrow_mut();
        state.composer_text.remove(id);
        state.discarded_composers.push(id.to_owned());
    }
    fn composer_draft_text(&self, id: &str) -> String {
        self.0.borrow().composer_text.get(id).cloned().unwrap_or_default()
    }
    fn clear_design_element_chips(&self, id: &str) {
        self.0.borrow_mut().design_chips.remove(id);
    }
}

/// Ids handed out in order, then sequential ones.
pub struct ScriptedIds {
    pub script: Mutex<Vec<String>>,
    pub fallback: SequentialIds,
}

impl IdSource for ScriptedIds {
    fn uuid(&self) -> String {
        let mut script = self.script.lock().unwrap();
        if script.is_empty() { self.fallback.uuid() } else { script.remove(0) }
    }
}

pub struct Fixture {
    pub drafts: ChatDrafts,
    pub host: RecordingHost,
    pub storage: Rc<MemoryStorage>,
}

pub fn fixture_with(ids: Arc<dyn IdSource>, is_safe: impl Fn(&str) -> bool + 'static) -> Fixture {
    let host = RecordingHost::default();
    let storage = Rc::new(MemoryStorage::new());
    let kv: Rc<dyn KeyValueStorage> = storage.clone();
    let drafts = ChatDrafts::new(Box::new(host.clone()), Some(kv), Arc::new(FakeClock::new(1_000)), ids, is_safe);
    Fixture { drafts, host, storage }
}

pub fn fixture() -> Fixture {
    fixture_with(Arc::new(SequentialIds::new(0xd4, 0)), |_| true)
}
