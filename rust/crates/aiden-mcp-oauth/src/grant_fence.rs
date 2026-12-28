//! `fenceBotAuthority` (`main/services/mcp-oauth-store.ts`): work checked against a connector's
//! sign-in hears of every write that changes the sign-in itself, on both sides of the write.
//!
//! A routine token refresh keeps the grant (`sameMcpOAuthGrant`). It says nothing, or a Bot whose
//! own call refreshed the token would end its own reply.

use std::sync::Arc;

use crate::session::{McpOAuthSession, has_mcp_oauth_session_data, same_mcp_oauth_grant};
use crate::store::{McpOAuthSessionStore, McpOAuthStoreError};

/// A session store that reports changed grants.
pub struct GrantFencedStore {
    store: Arc<dyn McpOAuthSessionStore>,
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl GrantFencedStore {
    /// `store`, calling `changed` before and after each write that changes a grant.
    pub fn new(store: Arc<dyn McpOAuthSessionStore>, changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { store, changed }
    }

    fn fenced<T>(&self, changes: bool, write: impl FnOnce() -> T) -> T {
        if changes {
            (self.changed)();
        }
        let result = write();
        if changes {
            (self.changed)();
        }
        result
    }

    /// The saved session; an entry that cannot be read is `None`, which counts as changed.
    fn saved(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Option<McpOAuthSession> {
        self.store.get(server_id, is_current).ok()
    }
}

impl McpOAuthSessionStore for GrantFencedStore {
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.store.get(server_id, is_current)
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        let same = self.saved(server_id, is_current).is_some_and(|saved| same_mcp_oauth_grant(&saved, session));
        self.fenced(!same, || self.store.set(server_id, session, is_current))
    }

    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        let empty = self.saved(server_id, is_current).is_some_and(|saved| !has_mcp_oauth_session_data(&saved));
        self.fenced(!empty, || self.store.clear(server_id, is_current))
    }

    fn update(
        &self,
        server_id: &str,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        let mut changes = false;
        let result = self.store.update(
            server_id,
            &mut |saved| {
                let next = mutate(saved)?;
                if !same_mcp_oauth_grant(saved, &next) {
                    changes = true;
                    (self.changed)();
                }
                Some(next)
            },
            is_current,
        );
        if changes {
            (self.changed)();
        }
        result
    }

    fn clear_all(&self, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.fenced(true, || self.store.clear_all(is_current))
    }
}
