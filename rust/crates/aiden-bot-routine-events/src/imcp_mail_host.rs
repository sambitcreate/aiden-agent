//! Existing approved iMCP Mail reads, independent of any inference/default model
//! (`main/services/bot-routine-events/imcp-mail-host.ts`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::tool_authority::{bot_mcp_live_tool_grant_facts, bot_mcp_live_tool_matches_grant};
use aiden_json::{Object, Value};
use aiden_mcp::server::McpServer;
use aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels;
use async_trait::async_trait;

use crate::connector_bindings::imcp_mail_tool_schema_eligible;
use crate::connector_operation::{
    AdmittedSource, BotConnectorMcpClientPort, ClientAction, ClientOutput, GuardSlot, HostCheck, HostResult,
    OwnedLease, authorize_source, bot_active, client_output, plain_check, run_connector_operation,
};
use crate::connector_source_admission::BotConnectorSourceAdmission;
use crate::connector_text::bounded_connector_text;
use crate::connector_types::{BotConnectorWatchError, ImcpMailWatchBinding, Refusals};
use crate::connector_watch_imcp::{ImcpWatchPort, ImcpWatchTool, connector_watch_json};
use crate::runtime_scope::{CheckFn, MetadataRenewal, run_metadata_renewal};
use crate::util::{AbortSignal, BoxFuture, utf16_len};

pub const REQUIRED: [&str; 2] = ["mail_mailboxes_list", "mail_messages_search"];
const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
const UNVERIFIED: &str = "This iMCP version does not provide the verified read-only Mail tools. Review its setup in Settings → Skills & Connectors → Connectors.";
const INCOMPLETE: &str = "The Mail mailbox list was incomplete.";

fn fail<T>(message: &str) -> HostResult<T> {
    Err(BotConnectorWatchError::unavailable(message))
}

/// `inspectImcpMailSourceTools`.
pub fn inspect_imcp_mail_source_tools(
    grant: &BotRuntimeConnectionAuthority,
    tools: &[BotMcpRemoteTool],
    expected: Option<&ImcpMailWatchBinding>,
) -> HostResult<Vec<BotRuntimeMcpToolAuthority>> {
    REQUIRED
        .iter()
        .map(|name| {
            let mut live = tools.iter().filter(|tool| tool.name == *name);
            let (Some(live), None) = (live.next(), live.next()) else { return fail(UNVERIFIED) };
            let allowed = grant.tools.iter().find(|tool| tool.name == *name && tool.effect == "read");
            if !imcp_mail_tool_schema_eligible(live)
                || !allowed.is_some_and(|allowed| bot_mcp_live_tool_matches_grant(allowed, Some(live)))
            {
                return fail(UNVERIFIED);
            }
            let Some(exact) = bot_mcp_live_tool_grant_facts(live) else { return fail(UNVERIFIED) };
            if expected.is_some_and(|expected| !expected.tools.contains(&exact)) {
                return fail("This connector's read tools changed. Choose its source again.");
            }
            Ok(exact)
        })
        .collect()
}

/// Ports behind [`create_imcp_mail_host`].
pub trait ImcpMailHostPorts: Send + Sync + 'static {
    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>>;
    fn admit(&self, bot_id: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>>;
    fn assert_connection(
        &self,
        held: BotConnectorSourceAdmission,
        server: McpServer,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        foreground: bool,
    ) -> BoxFuture<'static, HostResult<()>>;
    fn connection(
        &self,
        held: BotConnectorSourceAdmission,
        server: McpServer,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        metadata: Vec<BotMcpRemoteTool>,
        foreground: bool,
    ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>>;
    fn with_client(
        &self,
        server: McpServer,
        signal: AbortSignal,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>>;
    fn is_paused(&self, bot_id: String) -> BoxFuture<'static, HostResult<bool>>;
}

/// `createImcpMailHost`.
#[derive(Clone)]
pub struct ImcpMailHost {
    ports: Arc<dyn ImcpMailHostPorts>,
}

pub fn create_imcp_mail_host<P: ImcpMailHostPorts>(ports: P) -> ImcpMailHost {
    ImcpMailHost { ports: Arc::new(ports) }
}

/// One operation's request.
struct OperationInput {
    bot_id: String,
    server_id: String,
    binding: Option<ImcpMailWatchBinding>,
    signal: AbortSignal,
    foreground: Option<CheckFn>,
    /// An admission the caller owns and keeps.
    existing: Option<BotConnectorSourceAdmission>,
    capture: Option<GuardSlot>,
}

impl OperationInput {
    fn watch(bot_id: &str, binding: &ImcpMailWatchBinding, signal: AbortSignal) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            server_id: binding.server_id.clone(),
            binding: Some(binding.clone()),
            signal,
            foreground: None,
            existing: None,
            capture: None,
        }
    }
}

impl ImcpMailHost {
    async fn operation<T: Send + 'static>(
        &self,
        input: OperationInput,
        action: impl FnOnce(Arc<dyn ImcpWatchPort>, BotRuntimeConnectionAuthority) -> BoxFuture<'static, HostResult<T>>
        + Send
        + 'static,
    ) -> HostResult<T> {
        let OperationInput { bot_id, server_id, binding, signal, foreground, existing, capture } = input;
        let whole = AbortSignal::any(&[signal, AbortSignal::timeout(OPERATION_TIMEOUT)]);
        let lease = OwnedLease::default();
        let refusals = Refusals::default();
        let is_foreground = foreground.is_some();
        let active = {
            let (ports, bot_id) = (self.ports.clone(), bot_id.clone());
            bot_active(whole.clone(), move || ports.is_paused(bot_id.clone()), foreground)
        };
        let scope = is_foreground.then(|| active.clone());
        let work = {
            let (ports, lease, whole, server_id) =
                (self.ports.clone(), lease.clone(), whole.clone(), server_id.clone());
            let kept = refusals.clone();
            async move {
                active().await?;
                let server = ports.server(server_id.clone()).await?;
                active().await?;
                let held = match existing {
                    Some(existing) => existing,
                    None => {
                        let admitted = ports.admit(bot_id, server_id.clone()).await?;
                        lease.hold(&admitted);
                        admitted
                    }
                };
                let combined = AbortSignal::any(&[whole, held.signal.clone()]);
                let recheck: HostCheck = {
                    let (ports, server_id) = (ports.clone(), server_id.clone());
                    Arc::new(move || {
                        let saved = ports.server(server_id.clone());
                        Box::pin(async move { saved.await.map(|_| ()) })
                    })
                };
                let source = AdmittedSource { signal: combined.clone(), held, active, recheck, refusals: kept };
                source.current().await?;
                // A Custom/Chat source ceiling without either verified read refuses before even its
                // selected metadata request.
                let lacks_reads = source.held.selected_connection.as_ref().is_some_and(|selected| {
                    let reads = |name| selected.tools.iter().any(|tool| tool.name == name && tool.effect == "read");
                    !REQUIRED.into_iter().all(reads)
                });
                if lacks_reads {
                    return fail(
                        "Allow the verified Mail read tools and Schedules in this Bot's current Access settings.",
                    );
                }
                let client_ports = ports.clone();
                let client_server = server.clone();
                let use_client: ClientAction = Box::new(move |raw| {
                    Box::pin(async move {
                        let port = Arc::new(MailPort {
                            ports: client_ports,
                            server: client_server,
                            server_id,
                            source,
                            raw,
                            binding,
                            foreground: is_foreground,
                            eligible: Mutex::default(),
                        });
                        let grant = port.inspect().await?;
                        if let Some(slot) = capture {
                            let guard = port.source.guard(port.raw.clone());
                            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(guard);
                        }
                        let value = action(port, grant).await?;
                        Ok(Box::new(value) as ClientOutput)
                    })
                });
                client_output(ports.with_client(server, combined, use_client).await?)
            }
        };
        run_connector_operation(&server_id, &whole, scope, &lease, &refusals, work).await
    }

    /// `withPort`.
    pub async fn with_port<T: 'static + Send>(
        &self,
        bot_id: &str,
        binding: &ImcpMailWatchBinding,
        signal: AbortSignal,
        action: impl FnOnce(Arc<dyn ImcpWatchPort>) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> HostResult<T> {
        let input = OperationInput::watch(bot_id, binding, signal);
        self.operation(input, move |port, _grant| Box::pin(async move { Ok(action(port).await?) })).await
    }

    /// `authorize`.
    pub async fn authorize(
        &self,
        bot_id: &str,
        binding: &ImcpMailWatchBinding,
        signal: AbortSignal,
    ) -> HostResult<BotConnectorSourceAdmission> {
        let admit = self.ports.admit(bot_id.to_owned(), binding.server_id.clone());
        let (host, bot_id, binding) = (self.clone(), bot_id.to_owned(), binding.clone());
        let validate = Arc::new(move |held, slot| -> BoxFuture<'static, HostResult<()>> {
            let host = host.clone();
            let input = OperationInput {
                existing: Some(held),
                capture: Some(slot),
                ..OperationInput::watch(&bot_id, &binding, signal.clone())
            };
            Box::pin(async move { host.operation(input, |_, _| Box::pin(std::future::ready(Ok(())))).await })
        });
        authorize_source(admit, validate).await
    }

    /// `discover`.
    pub async fn discover(
        &self,
        bot_id: &str,
        server_id: &str,
        signal: AbortSignal,
        assert_active: CheckFn,
    ) -> HostResult<Vec<ImcpMailWatchBinding>> {
        let input = OperationInput {
            bot_id: bot_id.to_owned(),
            server_id: server_id.to_owned(),
            binding: None,
            signal: signal.clone(),
            foreground: Some(assert_active),
            existing: None,
            capture: None,
        };
        let server_id = server_id.to_owned();
        let discover = move |port: Arc<dyn ImcpWatchPort>,
                             grant: BotRuntimeConnectionAuthority|
              -> BoxFuture<'static, HostResult<Vec<ImcpMailWatchBinding>>> {
            Box::pin(async move {
                port.assert_eligible(ImcpWatchTool::MailMailboxesList, &signal).await?;
                let no_args = Value::Object(Object::new());
                let reply = port.call(ImcpWatchTool::MailMailboxesList, no_args, &signal).await?;
                mailbox_bindings(&connector_watch_json(&reply)?, &server_id, &grant)
            })
        };
        self.operation(input, discover).await
    }
}

/// The exact mailboxes of one complete list. A row without both identities is left out.
fn mailbox_bindings(
    list: &Value,
    server_id: &str,
    grant: &BotRuntimeConnectionAuthority,
) -> HostResult<Vec<ImcpMailWatchBinding>> {
    let rows = list.get("itemListElement").and_then(Value::as_array).filter(|rows| rows.len() <= 500);
    let Some(rows) = rows else { return fail(INCOMPLETE) };
    let tools: Vec<_> =
        REQUIRED.iter().filter_map(|name| grant.tools.iter().find(|tool| tool.name == *name).cloned()).collect();
    let identity = |value: &Value, limit| {
        value.get("@id").and_then(Value::as_str).filter(|id| utf16_len(id) <= limit).map(str::to_owned)
    };
    let label = |value: Option<&Value>, fallback: &str| {
        value.and_then(Value::as_str).map_or_else(|| fallback.to_owned(), |text| bounded_connector_text(text, 500))
    };
    let binding = |row: &Value| {
        let mailbox = identity(row, 200)?;
        let account_row = row.get("account")?;
        Some(ImcpMailWatchBinding {
            adapter: "imcp-mail-v1".to_owned(),
            server_id: server_id.to_owned(),
            connection: grant.clone(),
            tools: tools.clone(),
            mailbox,
            account: identity(account_row, 500)?,
            labels: ScheduledTaskConnectorSourceLabels {
                provider_label: "iMCP Mail".to_owned(),
                account_label: label(account_row.get("email"), "Selected Mail account"),
                resource_label: label(row.get("name").filter(|name| name.as_str() != Some("")), "Mail mailbox"),
            },
        })
    };
    Ok(rows.iter().filter_map(binding).collect())
}

/// One admitted Mail client. Every read needs its own admission, checked against the live tools.
struct MailPort {
    ports: Arc<dyn ImcpMailHostPorts>,
    server: McpServer,
    server_id: String,
    source: AdmittedSource,
    raw: Arc<dyn BotConnectorMcpClientPort>,
    binding: Option<ImcpMailWatchBinding>,
    foreground: bool,
    eligible: Mutex<Option<ImcpWatchTool>>,
}

impl MailPort {
    /// The live tools still carry the accepted connection and reads.
    async fn inspect(&self) -> HostResult<BotRuntimeConnectionAuthority> {
        let Self { ports, server, server_id, source, raw, binding, foreground, .. } = self;
        source.current().await?;
        ports.assert_connection(source.held.clone(), server.clone(), raw.clone(), *foreground).await?;
        source.current().await?;
        let current = plain_check(&source.current_check(), &source.refusals);
        let renewal = MetadataRenewal::new(server_id.clone(), source.signal.clone(), current);
        let tools = run_metadata_renewal(renewal, async { raw.list(None).await }).await?;
        source.current().await?;
        let connection =
            ports.connection(source.held.clone(), server.clone(), raw.clone(), tools.clone(), *foreground).await?;
        source.current().await?;
        if binding.as_ref().is_some_and(|binding| binding.connection != connection) {
            return fail("This Mail connector's account or access changed. Choose its source again.");
        }
        inspect_imcp_mail_source_tools(&connection, &tools, binding.as_ref())?;
        Ok(connection)
    }
}

#[async_trait]
impl ImcpWatchPort for MailPort {
    async fn assert_eligible(&self, tool: ImcpWatchTool, call_signal: &AbortSignal) -> Result<(), String> {
        self.source.assert_current().await?;
        call_signal.check()?;
        if !REQUIRED.contains(&tool.as_str()) {
            return self.source.refuse("This Mail watch requested an unsupported operation.");
        }
        self.inspect().await.map_err(|error| self.source.refusals.text(error))?;
        call_signal.check()?;
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner) = Some(tool);
        Ok(())
    }

    async fn call(&self, tool: ImcpWatchTool, args: Value, call_signal: &AbortSignal) -> Result<Value, String> {
        {
            let mut eligible = self.eligible.lock().unwrap_or_else(PoisonError::into_inner);
            if *eligible != Some(tool) {
                return self.source.refuse("This Mail read has no current one-operation admission.");
            }
            *eligible = None;
        }
        self.source.assert_current().await?;
        call_signal.check()?;
        let result = self.raw.call(tool.as_str(), args).await?;
        self.source.assert_current().await?;
        call_signal.check()?;
        Ok(result)
    }
}
