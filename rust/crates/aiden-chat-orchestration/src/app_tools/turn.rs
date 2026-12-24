//! The cards one reply may show, and the only way a tool makes one.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_app_proposals::{
    AppProposalService, CreateProposal, MAX_PROPOSALS_PER_MESSAGE, ProposalKind, ProposalRef, ProposalView,
};
use aiden_core::IdSource;
use aiden_json::Value;

const FULL: &str = "This response already has eight proposal cards.";

/// Told after each card, so the reply on screen can show it at once.
pub type OnShown = Box<dyn Fn(&[ProposalRef]) + Send + Sync>;

#[derive(Default)]
struct Shown {
    refs: Vec<ProposalRef>,
    /// Cards being stored right now; they already hold their place in the reply.
    pending: usize,
}

/// One reply's cards.
pub struct ProposalTurn {
    chat_id: String,
    workspace_id: Option<String>,
    workspace_name: Option<String>,
    service: Arc<AppProposalService>,
    ids: Arc<dyn IdSource>,
    shown: Mutex<Shown>,
    on_shown: OnShown,
}

impl std::fmt::Debug for ProposalTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposalTurn").field("chat_id", &self.chat_id).finish_non_exhaustive()
    }
}

/// Gives the reserved place back when storing the card fails.
struct Place<'a>(&'a ProposalTurn);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.shown().pending -= 1;
    }
}

impl ProposalTurn {
    /// The cards of one reply in `chat_id`.
    pub fn new(chat_id: &str, service: Arc<AppProposalService>, ids: Arc<dyn IdSource>, on_shown: OnShown) -> Self {
        Self {
            chat_id: chat_id.to_owned(),
            workspace_id: None,
            workspace_name: None,
            service,
            ids,
            shown: Mutex::default(),
            on_shown,
        }
    }

    /// The workspace the chat works in; every card is bound to it.
    #[must_use]
    pub fn in_workspace(mut self, id: &str, name: Option<&str>) -> Self {
        self.workspace_id = Some(id.to_owned());
        self.workspace_name = name.map(str::to_owned);
        self
    }

    /// The chat.
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// Its workspace.
    pub fn workspace_id(&self) -> Option<&str> {
        self.workspace_id.as_deref()
    }

    /// Its workspace's name.
    pub fn workspace_name(&self) -> Option<&str> {
        self.workspace_name.as_deref()
    }

    /// Cards shown so far.
    pub fn refs(&self) -> Vec<ProposalRef> {
        self.shown().refs.clone()
    }

    pub(crate) fn uuid(&self) -> String {
        self.ids.uuid()
    }

    fn shown(&self) -> std::sync::MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Refuses early when the reply has no room, before any work is done for the card.
    pub(crate) fn can_present(&self) -> Result<(), String> {
        let shown = self.shown();
        if shown.refs.len() + shown.pending >= MAX_PROPOSALS_PER_MESSAGE { Err(FULL.to_owned()) } else { Ok(()) }
    }

    /// A card for this chat, not stored yet.
    pub(crate) fn draft(
        &self,
        kind: ProposalKind,
        title: impl Into<String>,
        summary: impl Into<String>,
        payload: Value,
    ) -> CreateProposal {
        CreateProposal {
            workspace_id: self.workspace_id.clone(),
            ..CreateProposal::new(&self.chat_id, kind, title, summary, payload)
        }
    }

    /// Stores the card and shows it. Its place is taken first, so tools running at the same time
    /// never store a card the reply cannot show.
    pub(crate) fn present(&self, draft: CreateProposal) -> Result<ProposalView, String> {
        {
            let mut shown = self.shown();
            if shown.refs.len() + shown.pending >= MAX_PROPOSALS_PER_MESSAGE {
                return Err(FULL.to_owned());
            }
            shown.pending += 1;
        }
        let place = Place(self);
        let created = self.service.create(draft).map_err(|error| error.message)?;
        let refs = {
            let mut shown = self.shown();
            shown.refs.push(created.reference);
            shown.refs.clone()
        };
        drop(place);
        (self.on_shown)(&refs);
        Ok(created.view)
    }
}
