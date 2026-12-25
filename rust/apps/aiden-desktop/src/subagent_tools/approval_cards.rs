//! The approval cards of helpers and workflow stages (`requestApproval` in main's `llm-client.ts`
//! and `ApprovalPrompt.details`): every card carries what it decides on, the exact command, file
//! change or connector arguments, for the window and for a paired phone alike.

use std::sync::Arc;

use aiden_core::IdSource;
use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind};
use aiden_json::Value;
use aiden_subagent_tools::file_mutation::workspace_write::RequestApprovalFn as WorkspaceWriteRequestApprovalFn;
use aiden_subagent_tools::mcp::mutation::RequestMutationApprovalFn;
use aiden_subagent_tools::shell::broker::ShellRequestApprovalFn;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::web_search::ChildWebSearch;
use super::{DesktopSubagentTools, OutboundApprovalCallback};
use crate::app::UiSender;
use crate::turns::acp::{BoolApproval, DesktopAcpApprovals};

/// Tells a foreground helper which background run it goes on as.
type MarkDetached = Arc<dyn Fn(&str) + Send + Sync>;

/// The helper that asks.
#[derive(Clone, Debug)]
pub struct CardAsker {
    /// Its chat.
    pub chat_id: String,
    /// The run that started it.
    pub stream_id: String,
    /// It works in the background, so it goes on, and its card stays, when that run ends.
    pub background: bool,
    /// The helper's own run, which a person can move to the background while it works.
    pub helper_run: Option<String>,
}

impl CardAsker {
    /// The turn itself, for the helpers it is about to start.
    pub fn turn(chat_id: &str, stream_id: &str) -> Self {
        Self { chat_id: chat_id.to_owned(), stream_id: stream_id.to_owned(), background: false, helper_run: None }
    }
}

/// Shows the cards of one run's helpers.
#[derive(Clone)]
struct HelperCards {
    ui: UiSender,
    ids: Arc<dyn IdSource>,
    approvals: Arc<DesktopAcpApprovals>,
    asker: CardAsker,
}

impl HelperCards {
    /// Asks the person; `details` is what the card shows and decides on.
    async fn ask(
        self,
        tool_call_id: String,
        tool_name: String,
        summary: String,
        details: Option<Value>,
        cancel: CancellationToken,
    ) -> Result<bool, String> {
        let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };
        let card = BoolApproval { asker: self.asker, tool_call_id, tool_name, summary, details };
        self.approvals.request_bool_approval(&self.ui, &self.ids, &owner, card, cancel).await
    }
}

/// A broker's typed card details as the card and the phone read them. A card that cannot say what
/// it decides on is not shown: the call is refused.
fn card_details(details: &impl Serialize) -> Result<Option<Value>, String> {
    aiden_json::to_value(details)
        .map(Some)
        .map_err(|_| "This action could not be shown for approval, so it did not run.".to_owned())
}

impl DesktopSubagentTools {
    fn helper_cards(&self, asker: CardAsker) -> HelperCards {
        HelperCards { ui: self.ui.clone(), ids: Arc::clone(&self.ids), approvals: Arc::clone(&self.approvals), asker }
    }

    /// The person moves the helper `helper_run` to the background with `mark`: it is a background helper
    /// from then on, and its cards, an open one too, stay when the run that started it ends. They are
    /// kept first, because `mark` lets that run end.
    pub fn moving_to_background(self: &Arc<Self>, helper_run: &str, mark: MarkDetached) -> MarkDetached {
        let (tools, helper_run) = (Arc::clone(self), helper_run.to_owned());
        Arc::new(move |background_run| {
            tools.approvals.moved_to_background(&helper_run);
            mark(background_run);
        })
    }

    /// The card of a helper's file change: the diff, or the grant for the whole run.
    pub fn write_approval_callback(&self, asker: CardAsker) -> WorkspaceWriteRequestApprovalFn {
        let cards = self.helper_cards(asker);
        Arc::new(move |card, cancel, _owner| {
            let cards = cards.clone();
            Box::pin(async move {
                let details = card_details(&card.details)?;
                cards.ask(card.tool_call_id, card.tool_name, card.summary, details, cancel).await
            })
        })
    }

    /// The card of a helper's shell command: the exact command, or the grant for the whole run.
    pub fn shell_approval_callback(&self, asker: CardAsker) -> ShellRequestApprovalFn {
        let cards = self.helper_cards(asker);
        Arc::new(move |card, cancel, _owner| {
            let cards = cards.clone();
            Box::pin(async move {
                let details = card_details(&card.details)?;
                cards.ask(card.tool_call_id, card.tool_name, card.summary, details, cancel).await
            })
        })
    }

    /// The card of a helper's connector call that changes something: its arguments, and whether an
    /// earlier try may already have done it.
    pub fn mcp_mutation_approval_callback(&self, asker: CardAsker) -> RequestMutationApprovalFn {
        let cards = self.helper_cards(asker);
        Arc::new(move |card, cancel, _owner| {
            let cards = cards.clone();
            Box::pin(async move {
                let details = card_details(&card.details)?;
                cards.ask(card.tool_call_id, card.tool_name, card.summary, details, cancel).await
            })
        })
    }

    /// The card of a helper's web search or connector read (TS `prepareOutboundApproval` ->
    /// `input.requestApproval`). Its summary names the whole request, for a search of `web` also
    /// the provider the query goes to; it has no other details.
    pub fn outbound_approval_callback(
        &self,
        asker: CardAsker,
        web: Option<ChildWebSearch>,
    ) -> OutboundApprovalCallback {
        let cards = self.helper_cards(asker);
        Arc::new(move |card, cancel, _owner| {
            let (cards, web) = (cards.clone(), web.clone().filter(|_| card.tool_name == "web_search"));
            Box::pin(async move {
                let summary = match web {
                    Some(web) => match web.name_providers(&card.tool_call_id, &card.summary).await {
                        Some(summary) => summary,
                        // Web search was turned off since: the search itself says so, and sends
                        // nothing, because it may go only to providers named here.
                        None => return Ok(true),
                    },
                    None => card.summary,
                };
                cards.ask(card.tool_call_id, card.tool_name, summary, None, cancel).await
            })
        })
    }
}
