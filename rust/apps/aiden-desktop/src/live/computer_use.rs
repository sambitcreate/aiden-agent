//! Computer Use for Aiden Live (`authorizeAidenLiveComputerUse` and `prepareComputerUse` in
//! `main/services/gemini-live/service-main.ts`).
//!
//! The user's switch for a session gives out a token that starts Computer Use once. Every later
//! action checks again that the session, the window and the Computer Use setting still allow it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_computer_use::controller::ComputerUseController;
use aiden_json::json;
use aiden_live::gemini_live::computer_use_bridge::{ComputerUseControllerAdapter, create_live_computer_use_session};
use aiden_live::gemini_live::service::{
    ASSISTANT_LIVE_EVENT_CHANNEL, ComputerUsePrepareInput, ComputerUsePrepared, PrepareComputerUseFn,
    RendererDocumentOwner,
};

use crate::computer_use::DesktopComputerUse;

type Dispose = Box<dyn FnOnce() + Send>;

struct Grant {
    token: String,
    /// Stops watching the window that asked.
    dispose: Option<Dispose>,
}

type Grants = Arc<Mutex<HashMap<String, Grant>>>;

/// Gives out and redeems Live's one-use Computer Use tokens.
#[derive(Clone)]
pub struct LiveComputerUse {
    service: Arc<DesktopComputerUse>,
    /// `computerUseAuthorizations`: the latest token per window.
    grants: Grants,
}

impl LiveComputerUse {
    /// Over the Computer Use service every chat uses.
    #[must_use]
    pub fn new(service: Arc<DesktopComputerUse>) -> Self {
        Self { service, grants: Grants::default() }
    }

    /// `authorizeAidenLiveComputerUse`: a token for the next session, or `None` when Computer Use
    /// is off or not ready. A new token replaces the window's earlier one.
    pub async fn authorize(&self, owner: Arc<dyn RendererDocumentOwner>, token: String) -> Option<String> {
        if owner.is_destroyed() || !self.ready().await || owner.is_destroyed() {
            return None;
        }
        let key = owner_key(owner.as_ref());
        let (grants, invalidated_key, invalidated_token) = (Arc::clone(&self.grants), key.clone(), token.clone());
        let dispose = owner.on_invalidated(Box::new(move || {
            let mut grants = lock(&grants);
            if grants.get(&invalidated_key).is_some_and(|grant| grant.token == invalidated_token) {
                grants.remove(&invalidated_key);
            }
        }));
        let replaced = lock(&self.grants).insert(key, Grant { token: token.clone(), dispose: Some(dispose) });
        if let Some(dispose) = replaced.and_then(|grant| grant.dispose) {
            dispose();
        }
        Some(token)
    }

    /// `prepareComputerUse`: redeems the token and opens the session's controller.
    #[must_use]
    pub fn prepare_fn(&self) -> PrepareComputerUseFn {
        let this = self.clone();
        Arc::new(move |input| {
            let this = this.clone();
            Box::pin(async move { this.prepare(input).await })
        })
    }

    async fn prepare(&self, input: ComputerUsePrepareInput) -> Option<ComputerUsePrepared> {
        let ComputerUsePrepareInput { authorization, owner, session_id, signal, .. } = input;
        let token = authorization.filter(|token| !token.is_empty())?;
        let allowed = || !signal.is_aborted() && !owner.is_destroyed();
        if !allowed() || !self.redeem(&owner_key(owner.as_ref()), &token) {
            return None;
        }
        if !self.ready().await || !allowed() || !self.enabled().await {
            return None;
        }
        let controller = ComputerUseController::new(format!("live:{session_id}"), true, self.service.driver_factory());
        let is_authorized = {
            let (this, signal, owner) = (self.clone(), signal.clone(), Arc::clone(&owner));
            Arc::new(move || {
                let (this, signal, owner) = (this.clone(), signal.clone(), Arc::clone(&owner));
                Box::pin(async move { !signal.is_aborted() && !owner.is_destroyed() && this.enabled().await }) as _
            })
        };
        let on_activity = Arc::new(move |active: bool| {
            owner.send(
                ASSISTANT_LIVE_EVENT_CHANNEL,
                json!({ "type": "computer_use_state", "sessionId": session_id, "active": active }),
            );
        });
        let session = create_live_computer_use_session(
            Arc::new(ComputerUseControllerAdapter::new(Arc::new(controller))),
            is_authorized,
            Some(on_activity),
        );
        Some(ComputerUsePrepared {
            bridge: session.bridge,
            tools: session.tools,
            bind_send_result: session.bind_send_result,
        })
    }

    /// Takes the window's token if it is this one; it works once.
    fn redeem(&self, key: &str, token: &str) -> bool {
        let grant = {
            let mut grants = lock(&self.grants);
            if grants.get(key).is_none_or(|grant| grant.token != token) {
                return false;
            }
            grants.remove(key)
        };
        // Outside the lock: the window runs its own listeners here.
        if let Some(dispose) = grant.and_then(|grant| grant.dispose) {
            dispose();
        }
        true
    }

    /// The saved setting, read off the async threads like every other store read.
    async fn enabled(&self) -> bool {
        let service = Arc::clone(&self.service);
        tokio::task::spawn_blocking(move || service.is_enabled()).await.unwrap_or(false)
    }

    /// Computer Use is on and the helper has what it needs (`computerUseStatus.status()`).
    async fn ready(&self) -> bool {
        let service = Arc::clone(&self.service);
        tokio::task::spawn_blocking(move || {
            service.is_enabled() && service.current_status().is_ok_and(|status| status.ready)
        })
        .await
        .unwrap_or(false)
    }
}

fn owner_key(owner: &dyn RendererDocumentOwner) -> String {
    format!("{}:{}", owner.id(), owner.document_id())
}

fn lock(grants: &Grants) -> MutexGuard<'_, HashMap<String, Grant>> {
    grants.lock().unwrap_or_else(PoisonError::into_inner)
}
