//! Which connection a saved connector is (`resolveBotRuntimeMcpConnectionIdentities` in
//! `bot-capability-services-main.ts`).
//!
//! A Custom Bot's selection, a connected-app watch and a task that watches a calendar each store
//! this fingerprint, and Electron writes the same one. It changes with the connector's address, sign-in
//! or key, and stays when the connector is renamed.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::credential_signatures_core::{BotMcpSignIn, bot_mcp_credential_signature_core};
use aiden_bots::capability::incarnation_store::{BotCapabilityIncarnationStore, StoreIncarnationAdapter};
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::capability::store_core::{BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::mcp_inventory::{BotMcpIncarnationRow, BotMcpServer, resolve_bot_mcp_connection_identities};
use aiden_chat_orchestration::mcp::McpManager;
use aiden_config::PortableConfigStores;
use serde_json::Value;

/// The saved connectors as grants know them.
pub(in crate::bots) struct BotMcpIdentities {
    pub(super) manager: Arc<Mutex<Option<Arc<McpManager>>>>,
    pub(super) stores: Arc<PortableConfigStores>,
    pub(super) key_store: Arc<BotCapabilityOpaqueKeyStore>,
    pub(super) capability_store: Arc<BotCapabilityStore>,
}

impl BotMcpIdentities {
    fn manager(&self) -> Option<Arc<McpManager>> {
        self.manager.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(super) fn servers(&self) -> Result<Vec<BotMcpServer>, String> {
        super::configured_mcp_servers(&self.manager, &self.stores).map_err(|error| error.to_string())
    }

    pub(super) fn credential_signature(
        &self,
        server: &BotMcpServer,
        signal: &BotAbortSignal,
    ) -> Result<String, String> {
        if signal.aborted() {
            return Err(signal.reason());
        }
        let key = self.key_store.load().map_err(|error| error.to_string())?;
        let manager = self.manager();
        let oauth = manager.as_ref().and_then(|manager| manager.oauth());
        let session =
            if server.oauth { oauth.map(|oauth| oauth.store().get(&server.id, &|| !signal.aborted())) } else { None };
        // Replacing a connector's API key is a new grant, so it is part of the signature.
        let preset_key =
            manager.as_ref().and_then(|manager| manager.preset_key_for(server)).map_or(Value::Null, Value::String);
        let sign_in = match &session {
            None => BotMcpSignIn::None,
            Some(Ok(session)) => BotMcpSignIn::Session(session),
            Some(Err(error)) if error.is_storage_unavailable() => BotMcpSignIn::Unreadable,
            Some(Err(error)) => return Err(error.message().to_owned()),
        };
        bot_mcp_credential_signature_core(&key, server, &preset_key, sign_in).map_err(|error| error.to_string())
    }

    pub(super) fn incarnations(&self, pairs: &[(String, String)]) -> Result<Vec<BotMcpIncarnationRow>, String> {
        let inputs: Vec<BotCapabilityIncarnationInput> = pairs
            .iter()
            .map(|(source_id, signature)| BotCapabilityIncarnationInput {
                source_id: source_id.clone(),
                credential_signature: signature.clone(),
            })
            .collect();
        let rows = StoreIncarnationAdapter(Arc::clone(&self.capability_store))
            .reconcile_namespace(BotCapabilityIncarnationNamespace::Mcp, &inputs, Some("global"))
            .map_err(|error| error.to_string())?;
        let row = |row: aiden_bots::capability::store_core::BotCapabilityIncarnation| BotMcpIncarnationRow {
            source_id: row.source_id,
            resource_incarnation: row.resource_incarnation,
            credential_incarnation: row.credential_incarnation,
        };
        Ok(rows.into_iter().map(row).collect())
    }

    /// What a grant stores for `server_id`, read from the saved configuration and sign-in as they
    /// are now. `None` for a connector no grant can name.
    pub(in crate::bots) fn fingerprint(
        &self,
        server_id: &str,
        signal: &BotAbortSignal,
    ) -> Result<Option<String>, String> {
        let identities = resolve_bot_mcp_connection_identities(
            signal,
            &|| self.servers(),
            &|server, signal| self.credential_signature(server, signal),
            &|pairs| self.incarnations(pairs),
        )?;
        Ok(identities.into_iter().find(|one| one.server_id == server_id).map(|one| one.connection_fingerprint))
    }
}
