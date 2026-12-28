//! The cards a turn's tools show, from the call until the reply is saved with them (`appPanels` and
//! `appProposals` in `llm-client.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_json::Value;
use aiden_shared::app_controls::MAX_APP_CONTROL_PANELS;

use super::DesktopAppControls;
use crate::app::App;
use crate::app_proposals::DesktopAppProposals;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One turn's settings cards.
#[derive(Debug, Clone, Default)]
pub struct TurnPanels(Arc<Mutex<Vec<Value>>>);

impl TurnPanels {
    /// # Errors
    /// The reply has no room for another card.
    pub fn show(&self, panel: Value) -> Result<(), String> {
        let mut panels = locked(&self.0);
        if panels.len() >= MAX_APP_CONTROL_PANELS {
            return Err("This response already has four settings panels.".to_owned());
        }
        panels.push(panel);
        Ok(())
    }
}

/// Each chat's running turn.
#[derive(Debug, Default)]
pub struct ShownPanels(Mutex<HashMap<String, TurnPanels>>);

impl ShownPanels {
    /// `chat_id`'s next reply starts without cards; what an earlier turn left is not its own.
    pub fn begin_turn(&self, chat_id: &str) -> TurnPanels {
        let turn = TurnPanels::default();
        locked(&self.0).insert(chat_id.to_owned(), turn.clone());
        turn
    }

    fn take(&self, chat_id: &str) -> Vec<Value> {
        let turn = locked(&self.0).remove(chat_id);
        turn.map(|turn| std::mem::take(&mut *locked(&turn.0))).unwrap_or_default()
    }
}

/// The cards of a reply that just finished.
#[derive(Debug, Default)]
pub struct ReplyCards {
    panels: Vec<Value>,
    proposals: Option<Value>,
}

impl ReplyCards {
    /// A reply without words is still saved for its cards.
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty() && self.proposals.is_none()
    }

    pub fn attach(self, message: &mut Value) {
        let Some(message) = message.as_object_mut() else { return };
        if !self.panels.is_empty() {
            message.insert("appPanels", Value::Array(self.panels));
        }
        if let Some(proposals) = self.proposals {
            message.insert("appProposals", proposals);
        }
    }
}

/// Where the replies of this app find their cards, for the turns of paired phones.
#[derive(Debug, Clone, Default)]
pub struct ShownCards {
    controls: Weak<DesktopAppControls>,
    proposals: Weak<DesktopAppProposals>,
}

impl ShownCards {
    /// Takes what `chat_id`'s turn showed; the next reply starts with none.
    pub fn take(&self, chat_id: &str) -> ReplyCards {
        ReplyCards {
            panels: self.controls.upgrade().map(|controls| controls.shown.take(chat_id)).unwrap_or_default(),
            proposals: self.proposals.upgrade().and_then(|proposals| proposals.take_shown(chat_id)),
        }
    }
}

impl App {
    /// Where a finished reply finds its cards.
    pub fn shown_cards(&self) -> ShownCards {
        ShownCards {
            controls: Arc::downgrade(&self.app_controls_service()),
            proposals: Arc::downgrade(&self.app_proposals_service()),
        }
    }

    /// The cards of the reply just finished in `chat_id`.
    pub fn take_reply_cards(&mut self, chat_id: &str) -> ReplyCards {
        self.app_controls.proposals.refresh();
        self.shown_cards().take(chat_id)
    }
}
