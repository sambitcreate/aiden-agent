//! What the host tells the model on its own while a turn runs (`enteredCanvasTools` in
//! `llm-client.ts`): the design canvas's counts once a turn, and what is wrong with a page the
//! model just wrote.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentContext, AgentError, CancelSignal};
use async_trait::async_trait;

/// Notes a host adds to the requests of a chat's turn. Reading what they say may take time, so
/// both wait. A note sits in a system section of [`note_sections`], which the turn's journal keeps.
#[async_trait]
pub trait TurnNotes: Send + Sync {
    /// `initialStatusLine`: the canvas line the turn's first request carries, or `None`.
    async fn first_request_line(&self, chat_id: &str) -> Option<String>;

    /// The rest of `enteredCanvasTools.prepare`: `context` with the notes the next request carries.
    /// `signal` ends the wait.
    async fn next_request(&self, chat_id: &str, context: AgentContext, signal: &CancelSignal) -> AgentContext;
}

/// The sections a turn's journal keeps when a note adds them between two requests
/// (`durableSections`).
pub(crate) fn note_sections() -> Vec<String> {
    use crate::prompt::design_notes::{CANVAS_STATUS_SECTION, DESIGN_PAGE_INSPECT_SECTION};
    vec![CANVAS_STATUS_SECTION.to_owned(), DESIGN_PAGE_INSPECT_SECTION.to_owned()]
}

/// `context` with `AGENTS.md` as it is now.
pub(crate) fn with_current_agents_file(
    refresher: Option<&Arc<Mutex<crate::prompt::AgentsInstructionRefresher>>>,
    context: &AgentContext,
) -> Result<AgentContext, AgentError> {
    let mut next = context.clone();
    if let Some(refresher) = refresher {
        let mut refresher = refresher.lock().unwrap_or_else(PoisonError::into_inner);
        next.messages = refresher.apply(next.messages).map_err(AgentError::new)?;
    }
    Ok(next)
}

/// The turn's transcript with its first note (`withJournaledCanvasStatusNote`), journaled after
/// the history it follows; `None` without one.
pub(crate) async fn first_note(
    notes: Option<Arc<dyn TurnNotes>>,
    chat_id: &str,
    journal: &dyn aiden_agent_runtime::SessionPort,
    messages: Vec<aiden_agent_core::AgentMessage>,
    now: f64,
) -> Option<Vec<aiden_agent_core::AgentMessage>> {
    let line = notes?.first_request_line(chat_id).await?;
    let failed = |error: &aiden_agent_runtime::SessionError| {
        eprintln!("aiden: could not journal the design canvas status note: {error}");
    };
    Some(crate::prompt::design_notes::with_journaled_canvas_status_note(journal, &messages, &line, now, failed).await)
}
