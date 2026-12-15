//! Model-free, host-only authority for a cheap connected-app source read
//! (`main/services/bot-routine-events/connector-source-admission.ts`).

use std::sync::Arc;

use aiden_bots::capability::bindings::BoundBotConnection;
use aiden_bots::capability::connection_identity::COMPOSIO_SERVICE_ACCESS_IDENTITY;
use aiden_bots::capability::store::{
    BotCapabilityConnectorAdmission, BotCapabilityConnectorSourceInput, BotCapabilityStore,
};
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts;
use aiden_json::{Object, Value};

use crate::connector_operation::OwnedLease;
use crate::connector_types::Refusals;
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture, compare_js};

fn facts_fingerprint(value: &Value) -> Result<String, String> {
    let facts = crate::util::to_serde_json(value)?;
    Ok(aiden_bots::capability::shared::bot_capability_facts_fingerprint(&facts))
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `BotConnectorSourceAdmission`.
#[derive(Clone)]
pub struct BotConnectorSourceAdmission {
    pub selected_connection: Option<BotRuntimeConnectionAuthority>,
    pub signal: AbortSignal,
    pub assert_current_fn: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    pub revalidate_fn: Option<Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
    pub release_fn: Arc<dyn Fn() + Send + Sync>,
    /// What a check refused with, behind the text it answered.
    pub(crate) refusals: Refusals,
}

impl std::fmt::Debug for BotConnectorSourceAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotConnectorSourceAdmission")
            .field("has_connection", &self.selected_connection.is_some())
            .field("aborted", &self.signal.is_aborted())
            .finish()
    }
}

impl BotConnectorSourceAdmission {
    pub fn new(signal: AbortSignal) -> Self {
        Self {
            selected_connection: None,
            signal,
            assert_current_fn: None,
            revalidate_fn: None,
            release_fn: Arc::new(|| {}),
            refusals: Refusals::default(),
        }
    }

    pub fn with_connection(mut self, connection: Option<BotRuntimeConnectionAuthority>) -> Self {
        self.selected_connection = connection;
        self
    }

    pub fn with_assert_current(mut self, function: impl Fn() -> Result<(), String> + Send + Sync + 'static) -> Self {
        self.assert_current_fn = Some(Arc::new(function));
        self
    }

    pub fn with_revalidate(
        mut self,
        function: impl Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync + 'static,
    ) -> Self {
        self.revalidate_fn = Some(Arc::new(function));
        self
    }

    pub fn with_release(mut self, function: impl Fn() + Send + Sync + 'static) -> Self {
        self.release_fn = Arc::new(function);
        self
    }

    pub fn assert_current(&self) -> Result<(), String> {
        self.signal.check()?;
        match &self.assert_current_fn {
            Some(function) => function(),
            None => Ok(()),
        }
    }

    pub async fn revalidate_before_effect(&self) -> Result<(), String> {
        self.signal.check()?;
        match &self.revalidate_fn {
            Some(function) => function().await,
            None => Ok(()),
        }
    }

    pub fn release(&self) {
        (self.release_fn)();
    }
}

/// `BotRuntimeAuthorityAdmission`.
#[derive(Clone)]
pub struct BotRuntimeAuthorityAdmission {
    pub connections: Vec<BotRuntimeConnectionAuthority>,
    pub signal: AbortSignal,
    pub assert_current_fn: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    pub revalidate_fn: Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    pub release_fn: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for BotRuntimeAuthorityAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotRuntimeAuthorityAdmission")
            .field("connections", &self.connections.len())
            .field("aborted", &self.signal.is_aborted())
            .finish()
    }
}

impl BotRuntimeAuthorityAdmission {
    pub fn new(connections: Vec<BotRuntimeConnectionAuthority>, signal: AbortSignal) -> Self {
        Self {
            connections,
            signal,
            assert_current_fn: None,
            revalidate_fn: Arc::new(|| Box::pin(std::future::ready(Ok(())))),
            release_fn: Arc::new(|| {}),
        }
    }

    pub fn with_revalidate(
        mut self,
        function: impl Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync + 'static,
    ) -> Self {
        self.revalidate_fn = Arc::new(function);
        self
    }

    pub fn with_release(mut self, function: impl Fn() + Send + Sync + 'static) -> Self {
        self.release_fn = Arc::new(function);
        self
    }

    pub fn assert_current(&self) -> Result<(), String> {
        self.signal.check()?;
        if let Some(function) = &self.assert_current_fn {
            function()?;
        }
        Ok(())
    }

    pub async fn revalidate_before_effect(&self) -> Result<(), String> {
        self.signal.check()?;
        (self.revalidate_fn)().await?;
        self.signal.check()
    }

    pub fn release(&self) {
        (self.release_fn)();
    }
}

/// `composioSourceConnection`.
pub fn composio_source_connection(
    server_id: &str,
    connection_fingerprint: &str,
) -> Result<BotRuntimeConnectionAuthority, String> {
    if server_id != aiden_composio::service_tool::COMPOSIO_SERVICE_SERVER_ID || !is_hex64(connection_fingerprint) {
        return Err("This live connector has no current host attestation.".to_owned());
    }
    let live = bot_composio_service_descriptor();
    let tool = bot_mcp_live_tool_grant_facts(&live)
        .ok_or_else(|| "This live connector has no current host attestation.".to_owned())?;
    let tools = vec![tool];
    let toolset_fingerprint = toolset_fingerprint(&tools)?;
    let mut facts = Object::new();
    facts.insert("connectionFingerprint", Value::from(connection_fingerprint.to_owned()));
    facts.insert("toolsetFingerprint", Value::from(toolset_fingerprint.clone()));
    facts.insert("accessIdentity", Value::from(COMPOSIO_SERVICE_ACCESS_IDENTITY));
    let exact_fingerprint = facts_fingerprint(&Value::Object(facts))?;
    Ok(BotRuntimeConnectionAuthority {
        source_id: server_id.to_owned(),
        connection_fingerprint: connection_fingerprint.to_owned(),
        toolset_fingerprint,
        exact_fingerprint,
        tools,
    })
}

fn toolset_fingerprint(tools: &[BotRuntimeMcpToolAuthority]) -> Result<String, String> {
    let list = tools
        .iter()
        .map(|tool| {
            let mut entry = Object::new();
            entry.insert("name", Value::from(tool.name.clone()));
            entry.insert("exactFingerprint", Value::from(tool.exact_fingerprint.clone()));
            Value::Object(entry)
        })
        .collect();
    facts_fingerprint(&Value::Array(list))
}

const UNOPENED: &str = "Open this Bot and enable Schedules before checking a source.";

/// Ports for [`create_connector_source_admission`].
#[derive(Clone)]
pub struct ConnectorSourceAdmissionPorts {
    pub store: Arc<BotCapabilityStore>,
    pub audience_id: String,
    pub canonical_chat: Arc<dyn Fn(&str) -> BoxFuture<'static, Result<Option<String>, String>> + Send + Sync>,
    pub schedules_enabled: Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    pub source_selection_ids:
        Option<Arc<dyn Fn(&str) -> BoxFuture<'static, Result<Option<(String, String)>, String>> + Send + Sync>>,
}

fn bound_connection_to_authority(bound: &BoundBotConnection) -> BotRuntimeConnectionAuthority {
    BotRuntimeConnectionAuthority {
        source_id: bound.source_id.clone(),
        connection_fingerprint: bound.connection_fingerprint.clone(),
        toolset_fingerprint: bound.toolset_fingerprint.clone(),
        exact_fingerprint: bound.exact_fingerprint.clone(),
        tools: bound
            .tools
            .iter()
            .map(|tool| BotRuntimeMcpToolAuthority {
                tool_id: tool.exact_fingerprint.clone(),
                name: tool.name.clone(),
                effect: tool.effect.clone(),
                input_schema_fingerprint: tool.input_schema_fingerprint.clone(),
                output_schema_fingerprint: tool.output_schema_fingerprint.clone(),
                effect_fingerprint: tool.effect_fingerprint.clone(),
                exact_fingerprint: tool.exact_fingerprint.clone(),
            })
            .collect(),
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

const CHANGED: &str = "This Bot's source authority changed.";

/// The source one admission was asked for. Revalidation asks for exactly this again.
struct SourceRequest {
    ports: ConnectorSourceAdmissionPorts,
    bot_id: String,
    server_id: String,
    chat_id: String,
    selection_ids: Option<(String, String)>,
}

impl SourceRequest {
    fn admit(&self) -> Result<BotCapabilityConnectorAdmission, String> {
        let input = BotCapabilityConnectorSourceInput {
            audience_id: &self.ports.audience_id,
            bot_id: &self.bot_id,
            chat_id: &self.chat_id,
            server_id: &self.server_id,
            source_selection_ids: self
                .selection_ids
                .as_ref()
                .map(|(connection, schedules)| (connection.as_str(), schedules.as_str())),
        };
        self.ports.store.admit_connector_source(&input).map_err(text)
    }

    /// The store still grants what `admitted` was granted.
    async fn revalidate(&self, admitted: &BotCapabilityConnectorAdmission) -> Result<(), String> {
        admitted.lease.assert_current().map_err(text)?;
        if (self.ports.canonical_chat)(&self.bot_id).await?.as_ref() != Some(&self.chat_id)
            || !(self.ports.schedules_enabled)().await?
        {
            return Err(CHANGED.to_owned());
        }
        let current = self.admit()?;
        let same = current.connection == admitted.connection
            && current.policy.policy_epoch == admitted.policy.policy_epoch
            && current.chat.as_ref().map(|chat| chat.policy_epoch)
                == admitted.chat.as_ref().map(|chat| chat.policy_epoch);
        let checked = if same {
            current.lease.assert_current().and_then(|()| admitted.lease.assert_current()).map_err(text)
        } else {
            Err(CHANGED.to_owned())
        };
        current.lease.release();
        checked
    }
}

/// `createConnectorSourceAdmission`.
pub async fn create_connector_source_admission(
    bot_id: &str,
    server_id: &str,
    ports: &ConnectorSourceAdmissionPorts,
) -> Result<BotConnectorSourceAdmission, String> {
    let chat_id = (ports.canonical_chat)(bot_id).await?;
    let Some(chat_id) = chat_id else { return Err(UNOPENED.to_owned()) };
    if !(ports.schedules_enabled)().await? {
        return Err(UNOPENED.to_owned());
    }
    let selection_ids = match &ports.source_selection_ids {
        Some(selection_ids) => selection_ids(server_id).await?,
        None => None,
    };
    let request = Arc::new(SourceRequest {
        ports: ports.clone(),
        bot_id: bot_id.to_owned(),
        server_id: server_id.to_owned(),
        chat_id,
        selection_ids,
    });
    let admitted = Arc::new(request.admit()?);
    let signal = AbortSignal::new();
    let (target, lease_signal) = (signal.clone(), admitted.lease.signal());
    lease_signal.add_abort_listener(move || target.abort(CHANGED));
    // The listener is refused once the lease is already invalid.
    if lease_signal.aborted() {
        signal.abort(CHANGED);
    }
    let (current, revalidated, released) = (admitted.clone(), admitted.clone(), admitted.clone());
    let admission = BotConnectorSourceAdmission::new(signal)
        .with_connection(admitted.connection.as_ref().map(bound_connection_to_authority))
        .with_assert_current(move || current.lease.assert_current().map_err(text))
        .with_revalidate(move || {
            let (request, admitted) = (request.clone(), revalidated.clone());
            Box::pin(async move { request.revalidate(&admitted).await })
        })
        .with_release(move || released.lease.release());
    // Holds the lease until the first revalidation has passed, also when this stops being awaited.
    let lease = OwnedLease::default();
    lease.hold(&admission);
    let closing = lease.clone();
    let _release = Defer::new(move || closing.close());
    admission.revalidate_before_effect().await?;
    lease.keep();
    Ok(admission)
}

/// `imcpSourceConnection`.
pub fn imcp_source_connection(
    server_id: &str,
    connection_fingerprint: &str,
    metadata: &[aiden_bots::mcp_inventory::BotMcpRemoteTool],
) -> Result<BotRuntimeConnectionAuthority, String> {
    if server_id.is_empty() || !is_hex64(connection_fingerprint) || metadata.len() > 256 {
        return Err("This Mail client has no current exact source identity.".to_owned());
    }
    let mut tools = Vec::with_capacity(metadata.len());
    for tool in metadata {
        let facts = bot_mcp_live_tool_grant_facts(tool)
            .ok_or_else(|| "This Mail tool has no verified authority facts.".to_owned())?;
        tools.push(facts);
    }
    tools.sort_by(|a, b| compare_js(&a.name, &b.name));
    let names: std::collections::HashSet<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    if tools.is_empty() || names.len() != tools.len() {
        return Err("This Mail inventory is incomplete.".to_owned());
    }
    let toolset_fingerprint = toolset_fingerprint(&tools)?;
    let mut facts = Object::new();
    facts.insert("connectionFingerprint", Value::from(connection_fingerprint.to_owned()));
    facts.insert("toolsetFingerprint", Value::from(toolset_fingerprint.clone()));
    let exact_fingerprint = facts_fingerprint(&Value::Object(facts))?;
    Ok(BotRuntimeConnectionAuthority {
        source_id: server_id.to_owned(),
        connection_fingerprint: connection_fingerprint.to_owned(),
        toolset_fingerprint,
        exact_fingerprint,
        tools,
    })
}
