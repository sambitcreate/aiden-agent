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

use super::{DesktopSubagentTools, OutboundApprovalCallback};
use crate::app::UiSender;
use crate::turns::acp::{BoolApproval, DesktopAcpApprovals};

/// Shows the cards of one run's helpers.
#[derive(Clone)]
struct HelperCards {
    ui: UiSender,
    ids: Arc<dyn IdSource>,
    approvals: Arc<DesktopAcpApprovals>,
    stream_id: String,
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
        let card = BoolApproval { stream_id: self.stream_id, tool_call_id, tool_name, summary, details };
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
    fn helper_cards(&self, stream_id: String) -> HelperCards {
        HelperCards {
            ui: self.ui.clone(),
            ids: Arc::clone(&self.ids),
            approvals: Arc::clone(&self.approvals),
            stream_id,
        }
    }

    /// The card of a helper's file change: the diff, or the grant for the whole run.
    pub fn write_approval_callback(&self, stream_id: String) -> WorkspaceWriteRequestApprovalFn {
        let cards = self.helper_cards(stream_id);
        Arc::new(move |card, cancel, _owner| {
            let cards = cards.clone();
            Box::pin(async move {
                let details = card_details(&card.details)?;
                cards.ask(card.tool_call_id, card.tool_name, card.summary, details, cancel).await
            })
        })
    }

    /// The card of a helper's shell command: the exact command, or the grant for the whole run.
    pub fn shell_approval_callback(&self, stream_id: String) -> ShellRequestApprovalFn {
        let cards = self.helper_cards(stream_id);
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
    pub fn mcp_mutation_approval_callback(&self, stream_id: String) -> RequestMutationApprovalFn {
        let cards = self.helper_cards(stream_id);
        Arc::new(move |card, cancel, _owner| {
            let cards = cards.clone();
            Box::pin(async move {
                let details = card_details(&card.details)?;
                cards.ask(card.tool_call_id, card.tool_name, card.summary, details, cancel).await
            })
        })
    }

    /// The card of a helper's web search or connector read (TS `prepareOutboundApproval` ->
    /// `input.requestApproval`). Its summary names the whole request; it has no other details.
    pub fn outbound_approval_callback(&self, stream_id: String) -> OutboundApprovalCallback {
        let cards = self.helper_cards(stream_id);
        Arc::new(move |card, cancel, _owner| {
            Box::pin(cards.clone().ask(card.tool_call_id, card.tool_name, card.summary, None, cancel))
        })
    }
}
