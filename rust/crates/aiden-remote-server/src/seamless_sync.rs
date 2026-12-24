//! The contract revision 74 phone routes: `GET /inbox/events` (invalidation hints) and
//! `GET /chats/{id}/runs/current/prompt` (what the chat's run waits for).
//!
//! Both are for paired phones: a paired desktop has the host feed and the run streams instead.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_remote_host::inbox_hints::{InboxHintChatSource, InboxHintChats, InboxHintCursor};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};

use crate::chats::{ChatAccess, ChatService};
use crate::devices::{self, Device};
use crate::http::{Reply, endpoint_unavailable, require_no_query};
use crate::router::{Ctx, Request, Router, require_chat_access, run_device};
use crate::sse::{SseCursor, SseTiming, open_cursor_sse_boxed};

fn phones_only(device: &Device, message: &str) -> HostResult<()> {
    if device.is_desktop() { Err(HostError::service(ErrorCode::CapabilityDenied, message, 403)) } else { Ok(()) }
}

impl InboxHintChatSource for ChatService {
    fn host_feed_chats(&self) -> BoxFut<'_, HostResult<InboxHintChats>> {
        Box::pin(async move { Self::host_feed_chats(self) })
    }
}

impl Router {
    /// The revision 74 to 76 opt-ins offered to `device`: a phone, while each surface is wired.
    pub(crate) fn phone_sync_capabilities(&self, device: &Device) -> Vec<Capability> {
        let mut offered = Vec::new();
        if !device.is_desktop() {
            if self.extensions().inbox_hints.is_some() {
                offered.push(Capability::InboxEvents);
            }
            if self.extensions().host_runs.is_some() && self.deps().chats.is_some() {
                offered.push(Capability::RunsPromptSnapshot);
            }
            if self.extensions().app_proposals.is_some() {
                offered.push(Capability::AppProposalsRead);
            }
            if self.offers_push_alerts(device) {
                offered.push(Capability::PushAlerts);
            }
        }
        offered
    }

    /// `GET /inbox/events`.
    pub(crate) async fn inbox_events_route(
        &self,
        request: &Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        require_no_query(query)?;
        let device = self.authenticate(request, ctx, &[Capability::InboxEvents], path).await?;
        phones_only(&device, "Inbox hint streams are for paired phones.")?;
        let hints = self.extensions().inbox_hints.as_ref().ok_or_else(|| {
            HostError::service(ErrorCode::NotFound, "Inbox hints are unavailable on this Aiden installation.", 404)
        })?;
        let shutdown = self.deps().shutdown.child_token();
        let disconnect = shutdown.clone();
        let cursor = hints.open(
            &device.id,
            &device.capabilities,
            // A revocation that won while the request was read refuses the stream.
            || self.deps().devices.acquire(&device.id, false).map(drop),
            Arc::new(move || disconnect.cancel()),
        )?;
        let timing = SseTiming { heartbeat: hints.heartbeat(), ..self.deps().sse };
        Ok(open_cursor_sse_boxed(Box::new(InboxHintSse(cursor)), timing, shutdown, None, Vec::new()))
    }

    /// `GET /chats/{chatId}/runs/current/prompt`.
    pub(crate) async fn run_prompt_route(
        &self,
        request: &Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        chat_id: &str,
    ) -> HostResult<Reply> {
        require_no_query(query)?;
        let device = self.authenticate(request, ctx, &[Capability::RunsPromptSnapshot], path).await?;
        phones_only(&device, "Run prompt snapshots are for paired phones.")?;
        if !device.has(Capability::RunsObserve) || !device.has(Capability::ChatRead) {
            return Err(devices::capability_denied());
        }
        let (Some(runs), Some(chats)) = (&self.extensions().host_runs, &self.deps().chats) else {
            return Err(endpoint_unavailable());
        };
        require_chat_access(chats, &device, chat_id, ChatAccess::Read, "stream").await?;
        self.json(request, 200, &runs.current_pending_prompt(chat_id, &run_device(&device))?.to_value())
    }
}

/// The hint cursor behind the shared SSE pump. Dropping it unsubscribes.
struct InboxHintSse(InboxHintCursor);

impl SseCursor for InboxHintSse {
    fn pull(&mut self) -> Pull {
        self.0.pull()
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(self.0.changed())
    }

    fn close(&mut self, _finished: bool) {}

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}
