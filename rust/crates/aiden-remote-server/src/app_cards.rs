//! Cards about this app that a chat shows a paired phone: settings panels
//! (`/chats/{chatId}/controls/{panelId}`) and App Proposals
//! (`/chats/{chatId}/proposals/{proposalId}`, contract revision 75).

use std::sync::Arc;

use aiden_remote_host::app_proposals::{CardAccess, CardAuthority};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};

use crate::capability_refusals::negotiation_refusal;
use crate::chats::{ChatAccess, ChatService};
use crate::devices::{self, Device, HostSupport};
use crate::http::{Reply, require_no_query};
use crate::router::{Ctx, Request, Router, read_json_body, require_chat_access};

fn missing(message: &str) -> HostError {
    HostError::service(ErrorCode::NotFound, message, 404)
}

impl Router {
    /// Whether paired devices are offered chat controls right now.
    pub(crate) fn app_controls_offered(&self) -> bool {
        self.extensions().app_controls_enabled
            && self.extensions().app_controls.as_ref().is_some_and(|controls| controls.offered())
    }

    /// Whether a phone may take `app-proposals:read`: the cards are served, and the person allows
    /// chat controls from paired devices.
    pub(crate) fn grants_phone_sync(&self, device: &Device, capability: Capability) -> bool {
        self.phone_sync_capabilities(device).contains(&capability)
            && (capability != Capability::AppProposalsRead || self.app_controls_offered())
    }

    /// Why `device` may not take `capability`. A phone asking for App Proposals hears whether this
    /// installation has them, or whether the person has yet to allow them.
    pub(crate) fn grant_refusal(
        &self,
        device: &Device,
        capability: Capability,
        support: HostSupport,
    ) -> Option<HostError> {
        if capability != Capability::AppProposalsRead || device.is_desktop() {
            return negotiation_refusal(device, capability, support);
        }
        Some(if self.extensions().app_proposals.is_none() {
            missing("Chat proposals are unavailable on this Aiden installation.")
        } else {
            HostError::service(
                ErrorCode::CapabilityDenied,
                "Allow paired-device chat controls in Aiden Agent on your computer first.",
                403,
            )
        })
    }

    fn card_authority(&self, device: &Device, chats: &Arc<ChatService>, chat_id: &str) -> CardAuthority {
        let (devices, id) = (Arc::clone(&self.deps().devices), device.id.clone());
        let (chats, reader, chat_id) = (Arc::clone(chats), device.clone(), chat_id.to_owned());
        CardAuthority {
            device_id: device.id.clone(),
            capabilities: device.capabilities.clone(),
            current: Arc::new(move || devices.acquire(&id, false).is_ok()),
            authorize: Arc::new(move |access| {
                let (chats, device, chat_id) = (Arc::clone(&chats), reader.clone(), chat_id.clone());
                let access = match access {
                    CardAccess::Read => ChatAccess::Read,
                    CardAccess::Write => ChatAccess::Write,
                };
                Box::pin(async move { require_chat_access(&chats, &device, &chat_id, access, "chat").await.map(drop) })
            }),
        }
    }

    /// `/chats/{chatId}/controls/{panelId}`.
    pub(crate) async fn app_controls_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        (path, query): (&str, &str),
        (chat_id, panel_id): (&str, &str),
    ) -> HostResult<Reply> {
        require_no_query(query)?;
        let write = request.method == "POST";
        let grant = if write { Capability::AppControlsRespond } else { Capability::AppControlsRead };
        let device = self.authenticate(request, ctx, &[grant], path).await?;
        let (Some(controls), Some(chats)) = (&self.extensions().app_controls, &self.deps().chats) else {
            return Err(missing("Chat controls are unavailable."));
        };
        if !device.has(Capability::ChatRead) || !device.has(Capability::AppControlsRead) {
            return Err(devices::capability_denied());
        }
        let authority = self.card_authority(&device, chats, chat_id);
        (authority.authorize)(CardAccess::Read).await?;
        let value = if write {
            let body = read_json_body(request, 2_048).await?;
            controls.apply(&authority, chat_id, panel_id, &body).await?
        } else {
            controls.get(&authority, chat_id, panel_id)?
        };
        self.json(request, 200, &value)
    }

    /// `/chats/{chatId}/proposals/{proposalId}`.
    pub(crate) async fn app_proposals_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        (path, query): (&str, &str),
        (chat_id, proposal_id): (&str, &str),
    ) -> HostResult<Reply> {
        require_no_query(query)?;
        let write = request.method == "POST";
        let grant = if write { Capability::AppControlsRespond } else { Capability::AppProposalsRead };
        let device = self.authenticate(request, ctx, &[grant], path).await?;
        let reads = [Capability::ChatRead, Capability::AppControlsRead, Capability::AppProposalsRead];
        if !reads.iter().all(|capability| device.has(*capability)) {
            return Err(devices::capability_denied());
        }
        let (Some(proposals), Some(chats)) = (&self.extensions().app_proposals, &self.deps().chats) else {
            return Err(missing("Chat proposals are unavailable."));
        };
        let authority = self.card_authority(&device, chats, chat_id);
        let value = if write {
            let body = read_json_body(request, 32_768).await?;
            proposals.respond(&authority, chat_id, proposal_id, body).await?
        } else {
            proposals.get(&authority, chat_id, proposal_id).await?
        };
        self.json(request, 200, &value)
    }
}
