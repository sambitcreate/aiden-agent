//! The desktop ports behind a task's connected apps (`scheduled-task-connector-main.ts`).

use std::collections::HashSet;
use std::sync::Arc;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::Clock;
use aiden_json::Value as JsonValue;
use aiden_schedule::connector_discovery::{ConnectorDiscoveryError, DiscoveryScope, discover_task_connector_sources};
use aiden_schedule::connector_trigger::{
    BotConnectorWatchError, ConnectorDiscovery, ConnectorRead, ConnectorWatchBinding, ConnectorWatchConnection,
    ConnectorWatchItem, ConnectorWatchToolAuthority, TaskConnectorBaseline, TaskConnectorPorts, compare_imcp_watch,
};
use aiden_schedule::tool::ToolMcpServerDetails;
use aiden_schedule::trigger::{ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::mcp_details_for;
use super::task_calendar::TaskCalendar;

fn sha256_text(text: &str) -> String {
    aiden_fs::sha256::sha256_hex(text.as_bytes())
}

/// The desktop ports behind Find sources and a connected-app check
/// (`scheduled-task-connector-main.ts`): connections that are already open only.
#[derive(Clone)]
pub(super) struct DesktopConnectorPorts {
    pub(super) mcp: Arc<McpManager>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) calendar: TaskCalendar,
}

const MAIL_NOT_OPEN: &str =
    "The Mail connector isn't connected now. Reconnect it in Settings → Skills & Connectors → Connectors.";
/// main: imcp-mail-host.ts:205
const MAIL_INCOMPLETE: &str = "The Mail mailbox list was incomplete.";

impl DesktopConnectorPorts {
    fn details(&self) -> Vec<ToolMcpServerDetails> {
        mcp_details_for(&self.mcp)
    }

    fn call(&self, server_id: &str, tool: &str, arguments: Option<Value>) -> Result<Value, String> {
        let result = self
            .mcp
            .call_existing_tool(server_id, tool, arguments.map(JsonValue::from))
            .map_err(|error| error.to_string())?;
        let value = serde_json::to_value(&result).map_err(|error| error.to_string())?;
        connector_value(&value).ok_or_else(|| "The connector returned an unexpected result.".to_owned())
    }

    /// The mailboxes this open iMCP connection lists: `(mailbox, account)` pairs.
    fn mailboxes(&self, server_id: &str) -> Result<Vec<(String, String)>, ConnectorDiscoveryError> {
        let refused = |why: &str| ConnectorDiscoveryError::Refused(BotConnectorWatchError(why.to_owned()));
        if !self.mcp.has_existing_connector(server_id) {
            return Err(refused(MAIL_NOT_OPEN));
        }
        // A transport's own words may hold what the server sent, so they are not shown.
        let value = self.call(server_id, "mail_mailboxes_list", None).map_err(|_| ConnectorDiscoveryError::Other)?;
        let rows = value.get("itemListElement").and_then(Value::as_array).ok_or_else(|| refused(MAIL_INCOMPLETE))?;
        let mut out = Vec::new();
        for row in rows {
            let Some(mailbox) = row.get("@id").and_then(Value::as_str) else { continue };
            let Some(account) = row.get("account").and_then(|account| account.get("@id")).and_then(Value::as_str)
            else {
                continue;
            };
            out.push((mailbox.to_owned(), account.to_owned()));
        }
        Ok(out)
    }

    fn binding(&self, server: &ToolMcpServerDetails, mailbox: &str, account: &str) -> ConnectorWatchBinding {
        let fingerprint = aiden_schedule::tool::scheduled_mcp_server_binding_for(server).fingerprint;
        // TS `ImcpMailWatchBinding`: exactly the two verified read tools.
        let names: Vec<String> = vec!["mail_mailboxes_list".to_owned(), "mail_messages_search".to_owned()];
        let tool = |name: &str| ConnectorWatchToolAuthority {
            name: name.to_owned(),
            tool_id: name.to_owned(),
            effect: "read".to_owned(),
            input_schema_fingerprint: sha256_text(&format!("{name}:in")),
            output_schema_fingerprint: "no-schema".to_owned(),
            effect_fingerprint: "read".to_owned(),
            exact_fingerprint: sha256_text(&format!("{name}:exact")),
        };
        let tools: Vec<ConnectorWatchToolAuthority> = names.iter().map(|name| tool(name)).collect();
        let toolset = sha256_text(&names.join("\n"));
        ConnectorWatchBinding {
            adapter: "imcp-mail-v1".to_owned(),
            server_id: server.server.id.clone(),
            mailbox: Some(mailbox.to_owned()),
            account: Some(account.to_owned()),
            account_id: None,
            calendar_id: None,
            connection: ConnectorWatchConnection {
                source_id: server.server.id.clone(),
                connection_fingerprint: sha256_text(&format!("{fingerprint}:connection")),
                toolset_fingerprint: toolset.clone(),
                exact_fingerprint: sha256_text(&format!("{fingerprint}:{toolset}")),
                tools: tools.clone(),
            },
            tools,
            labels: ScheduledTaskConnectorSourceLabels {
                provider_label: server.server.name.clone(),
                account_label: "Selected Mail account".to_owned(),
                resource_label: mailbox.to_owned(),
            },
            contract: None,
        }
    }
}

#[async_trait]
impl TaskConnectorPorts for DesktopConnectorPorts {
    async fn discover(&self) -> ConnectorDiscovery {
        let scope = DiscoveryScope { mail: cfg!(target_os = "macos"), calendar: self.calendar.available() };
        let servers = self.details();
        let mail = |server: &ToolMcpServerDetails| {
            let (ports, server) = (self.clone(), server.clone());
            async move {
                // Each call waits for its server on a thread of its own.
                let listed = {
                    let (ports, server_id) = (ports.clone(), server.server.id.clone());
                    tokio::task::spawn_blocking(move || ports.mailboxes(&server_id)).await
                };
                let mailboxes = listed.unwrap_or(Err(ConnectorDiscoveryError::Other))?;
                Ok(mailboxes.iter().map(|(mailbox, account)| ports.binding(&server, mailbox, account)).collect())
            }
        };
        let calendar = |server: &ToolMcpServerDetails| {
            let (calendar, server_id) = (self.calendar.clone(), server.server.id.clone());
            async move { calendar.discover(&server_id).await }
        };
        discover_task_connector_sources(&servers, scope, mail, calendar).await
    }

    async fn read(
        &self,
        task_id: &str,
        binding: &ConnectorWatchBinding,
        condition: &ConnectorWatchCondition,
        baseline: Option<&TaskConnectorBaseline>,
    ) -> Result<ConnectorRead, BotConnectorWatchError> {
        if binding.adapter == "composio-calendar-v1" {
            return self.calendar.read(task_id, binding, condition, baseline).await;
        }
        let fail = |message: &str| BotConnectorWatchError(message.to_owned());
        let ConnectorWatchCondition::Email { unread_only, sender, subject } = condition else {
            return Err(fail("This task's source doesn't match what it watches."));
        };
        if !cfg!(target_os = "macos") {
            return Err(fail("Mail checks run on a Mac only."));
        }
        let baseline = match baseline {
            Some(TaskConnectorBaseline::Calendar(_)) => {
                return Err(fail("This task's saved Mail history is invalid. Find its source again."));
            }
            Some(TaskConnectorBaseline::Mail(baseline)) => Some(baseline),
            None => None,
        };
        let mailboxes = self.mailboxes(&binding.server_id).map_err(|_| {
            fail("The connected app couldn't be read. Check it in Settings → Skills & Connectors → Connectors.")
        })?;
        if !mailboxes.iter().any(|(mailbox, account)| {
            Some(mailbox) == binding.mailbox.as_ref() && Some(account) == binding.account.as_ref()
        }) {
            return Err(fail("This mailbox or account changed. Choose it again."));
        }
        let mut items: Vec<ConnectorWatchItem> = Vec::new();
        let mut identities = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut cursors = HashSet::new();
        for _ in 0..5 {
            let mut arguments = json!({
                "mailbox": binding.mailbox.clone().unwrap_or_default(),
                "limit": 50,
            });
            if *unread_only {
                arguments["isRead"] = json!(false);
            }
            if let Some(sender) = sender {
                arguments["sender"] = json!(sender);
            }
            if let Some(subject) = subject {
                arguments["subject"] = json!(subject);
            }
            if let Some(cursor) = &cursor {
                arguments["cursor"] = json!(cursor);
            }
            let value = self.call(&binding.server_id, "mail_messages_search", Some(arguments)).map_err(|_| {
                fail("The connected app couldn't be read. Check it in Settings → Skills & Connectors → Connectors.")
            })?;
            let rows = value
                .get("itemListElement")
                .and_then(Value::as_array)
                .ok_or_else(|| fail("The connector returned an unexpected result."))?;
            for row in rows {
                let Some(id) = row.get("@id").and_then(Value::as_str) else {
                    return Err(fail("The connector returned an invalid item."));
                };
                if row.get("mailbox").and_then(Value::as_str) != binding.mailbox.as_deref()
                    || row.get("isRead").and_then(Value::as_bool).is_none()
                {
                    return Err(fail("Mail returned a different mailbox or an invalid item."));
                }
                if !identities.insert(id.to_owned()) {
                    return Err(fail("Mail repeated a message across pages."));
                }
                let subject = row.get("subject").and_then(Value::as_str);
                let sender = row.get("sender").and_then(|sender| sender.get("email")).and_then(Value::as_str);
                let received = row.get("dateReceived").and_then(Value::as_str).unwrap_or_default();
                let read = row.get("isRead").and_then(Value::as_bool).unwrap_or(false);
                items.push(ConnectorWatchItem {
                    id: id.to_owned(),
                    title: subject.filter(|subject| !subject.is_empty()).unwrap_or("(No subject)").to_owned(),
                    signature: serde_json::to_string(&(subject, sender, received, read)).unwrap_or_default(),
                    starts_at: None,
                    cancelled: None,
                });
            }
            match value.get("nextCursor") {
                None | Some(Value::Null) => {
                    let now = i64::try_from(self.now_ms()).unwrap_or(0);
                    let (baseline, changes) = compare_imcp_watch("email", baseline, &items, now)?;
                    return Ok(ConnectorRead { items, baseline: TaskConnectorBaseline::Mail(baseline), changes });
                }
                Some(Value::String(next)) => {
                    if rows.is_empty() || !cursors.insert(next.clone()) {
                        return Err(fail("Mail repeated a cursor or returned an incomplete page."));
                    }
                    cursor = Some(next.clone());
                }
                Some(_) => return Err(fail("The connector returned an unexpected result.")),
            }
        }
        Err(fail("The mail result has more pages than this watch can safely read. Narrow its filter."))
    }

    async fn server(&self, server_id: &str) -> Option<ToolMcpServerDetails> {
        self.details().into_iter().find(|server| server.server.id == server_id)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }
}

/// `connectorWatchJson`: the bounded JSON behind one MCP result (structured content, or one text part).
fn connector_value(result: &Value) -> Option<Value> {
    let object = result.as_object()?;
    if let Some(structured) = object.get("structuredContent") {
        return Some(structured.clone());
    }
    let text = object.get("content")?.as_array()?.first()?.get("text")?.as_str()?;
    serde_json::from_str(text).ok()
}
