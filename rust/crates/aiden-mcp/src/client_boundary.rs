//! `main/services/mcp-connector-client-boundary.ts`: a connected-app watch works only through a
//! connection the person already approved. It never starts one and never joins one still waiting.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::inventory::{bot_connector_foreground_lifetime, bot_connector_inventory_server};
use crate::rpc::McpError;

/// `existingOrConnectMcpClient`: outside a watch, connect as usual; inside one, only a live client.
pub async fn existing_or_connect<T>(
    peek: impl FnOnce() -> Option<T>,
    connect: impl Future<Output = Result<T, McpError>>,
) -> Result<T, McpError> {
    if bot_connector_inventory_server().is_none() {
        return connect.await;
    }
    peek().ok_or_else(|| McpError::io("Connect this app in the foreground before the watch uses it."))
}

struct Attested<C> {
    client: Weak<C>,
    epoch: u64,
    fingerprint: String,
}

/// `McpConnectorSourceAttestations`: a source identity attested in the foreground belongs to one
/// approved client and one configuration epoch.
pub struct ConnectorSourceAttestations<C>(Mutex<HashMap<usize, Attested<C>>>);

impl<C> Default for ConnectorSourceAttestations<C> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<C> ConnectorSourceAttestations<C> {
    /// Records `fingerprint` (a SHA-256 hex digest) for `client`. Needs a current foreground owner
    /// action.
    pub fn attest(
        &self,
        client: &Arc<C>,
        epoch: u64,
        fingerprint: &str,
        assert_current: impl FnOnce() -> Result<(), McpError>,
    ) -> Result<(), McpError> {
        assert_current()?;
        let digest = fingerprint.len() == 64 && fingerprint.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let Some(lifetime) = bot_connector_foreground_lifetime().filter(|_| digest) else {
            return Err(McpError::io("Connector attestation requires a current foreground owner action."));
        };
        lifetime.signal.check()?;
        let mut values = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        values.retain(|_, value| value.client.strong_count() > 0);
        let attested = Attested { client: Arc::downgrade(client), epoch, fingerprint: fingerprint.to_owned() };
        values.insert(Arc::as_ptr(client) as usize, attested);
        Ok(())
    }

    /// The fingerprint attested for exactly this client in exactly this epoch.
    pub fn get(
        &self,
        client: &Arc<C>,
        epoch: u64,
        assert_current: impl FnOnce() -> Result<(), McpError>,
    ) -> Result<Option<String>, McpError> {
        assert_current()?;
        let values = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(values
            .get(&(Arc::as_ptr(client) as usize))
            .filter(|value| value.epoch == epoch && value.client.strong_count() > 0)
            .map(|value| value.fingerprint.clone()))
    }
}

/// The steps of [`admit_connector_discovery`].
pub trait ConnectorDiscoveryPorts<T> {
    /// The server being discovered.
    fn server_id(&self) -> &str;
    /// Refuses when the approved connection is gone.
    fn assert_existing(&self) -> Result<(), McpError>;
    /// Refuses when the saved configuration changed.
    fn assert_configured(&self) -> impl Future<Output = Result<(), McpError>> + Send;
    /// Assembles tools from the existing connection.
    fn run_existing(&self) -> impl Future<Output = Result<T, McpError>> + Send;
    /// The ordinary admission: credentials, cleanup queue, connect.
    fn normal_admission(&self) -> impl Future<Output = Result<T, McpError>> + Send;
}

/// `admitMcpConnectorDiscovery`: a watch's model assembly never waits in, or takes credentials
/// from, the ordinary admission queue.
pub async fn admit_connector_discovery<T>(ports: &impl ConnectorDiscoveryPorts<T>) -> Result<T, McpError> {
    let Some(selected) = bot_connector_inventory_server() else { return ports.normal_admission().await };
    if selected != ports.server_id() {
        return Err(McpError::io("Watch work cannot inspect another connector."));
    }
    ports.assert_existing()?;
    ports.assert_configured().await?;
    ports.assert_existing()?;
    ports.run_existing().await
}
