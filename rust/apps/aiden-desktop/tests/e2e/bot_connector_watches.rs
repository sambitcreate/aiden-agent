//! port-of: tests/e2e/bot-connector-watches.spec.ts
//!
//! Drives the app's own Watches tab. Everything behind it is the shipped code; only the two connected
//! apps (Mail and Google Calendar) and the Bot's model run are stood in for.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bot_routine_events::connector_operation::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult,
};
use aiden_bot_routine_events::connector_types::BotConnectorWatchBinding;
use aiden_bot_routine_events::connector_watch_composio::{CALENDAR_SCHEMA_SLUGS, ComposioCalendarRead};
use aiden_bot_routine_events::connector_watch_imcp::js_iso_string;
use aiden_bot_routine_events::connector_watch_startup::install_electron_connector_watch_transport;
use aiden_bot_routine_events::mcp_inventory::McpToolInventoryLimits;
use aiden_bot_routine_events::util::BoxFuture;
use aiden_bot_routine_events::watch_sources::BotWatchScriptGrant;
use aiden_bot_runtime::bot_session_service::{
    BotReplyOutcome, BotSendInput, BotSendResult, BotSessionFailure, BotSessionState as RuntimeSessionState,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::delivery::BotDeliveryOutcome;
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::open_work::host_origin::bot_routine_task_id_of;
use aiden_bots::scheduled_routines::{BotRoutineFiled, BotRoutineReport};
use aiden_bots::types::BotCreateInput;
use aiden_composio::service_tool::COMPOSIO_SERVICE_SERVER_ID;
use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::bots::handlers::DesktopBotHandlers;
use aiden_desktop::bots::panel::BotPanelPart;
use aiden_desktop::bots::pending_changes::{Attempt, ChangeOutcome, ChangeSlot};
use aiden_desktop::bots::routine_events::{
    DesktopBotEventRoutinesHost, DesktopRoutineEventsDeps, DesktopRoutineSessionPort, DesktopWithConnectorClient,
    ResolveIssueFn,
};
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::connector_watches::{BotConnectorWatchIdentityInput, PendingConnectorWatchOp};
use aiden_json::{Object, Value as AidenValue, json as aiden_json_lit};
use aiden_mcp::server::{McpServer, McpTransport};
use async_trait::async_trait;
use serde_json::{Value, json};

mod identity;

const BOT_MAIL: &str = "bot-mail";
const BOT_CALENDAR: &str = "bot-calendar";
const IMCP_SERVER_ID: &str = "preset-imcp";
const FIXTURE_ID: &str = "mcp-fixture";
const COMPOSIO_ACCOUNT_ID: &str = "ca_syntheticwork00001";
const TEAM_CALENDAR_ID: &str = "team-events@example.test";

// ---------------------------------------------------------------------------
// Deterministic loopback connector ports for real DesktopBotEventRoutinesHost
// ---------------------------------------------------------------------------

fn object_schema(properties: AidenValue, required: Vec<&str>) -> AidenValue {
    let mut object = Object::new();
    object.insert("type", AidenValue::from("object"));
    object.insert("properties", properties);
    object.insert("required", AidenValue::Array(required.into_iter().map(AidenValue::from).collect()));
    object.insert("additionalProperties", AidenValue::Bool(false));
    AidenValue::Object(object)
}

fn synthetic_mail_metadata() -> Vec<BotMcpRemoteTool> {
    let list = aiden_json_lit!({
        "type": "object",
        "additionalProperties": false,
        "properties": {}
    });
    let search = aiden_json_lit!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "sender": { "type": "string" },
            "subject": { "type": "string" },
            "mailbox": { "type": "string" },
            "start": { "type": "string" },
            "end": { "type": "string" },
            "isRead": { "type": "boolean" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
            "cursor": { "type": "string" }
        }
    });
    vec![
        BotMcpRemoteTool {
            name: "mail_mailboxes_list".into(),
            description: None,
            input_schema: Some(list),
            output_schema: None,
            annotations: Some(aiden_json_lit!({ "readOnlyHint": true, "openWorldHint": false })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "mail_messages_search".into(),
            description: None,
            input_schema: Some(search),
            output_schema: None,
            annotations: Some(aiden_json_lit!({ "readOnlyHint": true, "openWorldHint": false })),
            execution: None,
        },
    ]
}

fn synthetic_calendar_executor_output_schema() -> AidenValue {
    let string = aiden_json_lit!({ "type": "string" });
    let result = object_schema(
        aiden_json_lit!({
            "tool_slug": string.clone(),
            "index": { "type": "integer" },
            "response": { "type": ["object", "null"] },
            "error": { "type": ["string", "null"] }
        }),
        vec!["tool_slug", "index"],
    );
    let data = object_schema(
        aiden_json_lit!({
            "results": { "type": "array", "items": result },
            "total_count": { "type": "integer" },
            "success_count": { "type": "integer" },
            "error_count": { "type": "integer" },
            "session": { "type": ["object", "null"] },
            "next_steps": { "type": ["array", "null"] },
            "remote_file_info": { "type": ["object", "null"] }
        }),
        vec!["results", "total_count", "success_count", "error_count"],
    );
    object_schema(
        aiden_json_lit!({
            "successful": { "type": "boolean" },
            "error": { "type": ["string", "null"] },
            "data": data
        }),
        vec!["successful", "data"],
    )
}

fn synthetic_calendar_metadata() -> Vec<BotMcpRemoteTool> {
    let string = aiden_json_lit!({ "type": "string" });
    let search = object_schema(
        aiden_json_lit!({
            "queries": {
                "type": "array",
                "items": object_schema(aiden_json_lit!({ "use_case": string }), vec!["use_case"]),
                "minItems": 1,
                "maxItems": 1
            },
            "session": object_schema(aiden_json_lit!({ "generate_id": { "type": "boolean" } }), vec!["generate_id"])
        }),
        vec!["queries", "session"],
    );
    let schemas = object_schema(
        aiden_json_lit!({
            "tool_slugs": { "type": "array", "items": string },
            "include": { "type": "array", "items": { "type": "string", "enum": ["input_schema", "output_schema"] } },
            "session_id": string
        }),
        vec!["tool_slugs"],
    );
    let executor = object_schema(
        aiden_json_lit!({
            "tools": {
                "type": "array",
                "minItems": 1,
                "maxItems": 1,
                "items": object_schema(
                    aiden_json_lit!({
                        "tool_slug": { "type": "string", "enum": [CALENDAR_SCHEMA_SLUGS[0], CALENDAR_SCHEMA_SLUGS[1], CALENDAR_SCHEMA_SLUGS[2]] },
                        "arguments": { "type": "object" },
                        "account": { "type": "string", "minLength": 3, "maxLength": 256 }
                    }),
                    vec!["tool_slug", "arguments", "account"],
                )
            },
            "sync_response_to_workbench": { "type": "boolean", "const": false },
            "session_id": string
        }),
        vec!["tools", "sync_response_to_workbench"],
    );
    vec![
        BotMcpRemoteTool {
            name: "COMPOSIO_SEARCH_TOOLS".into(),
            description: None,
            input_schema: Some(search),
            output_schema: None,
            annotations: Some(aiden_json_lit!({ "readOnlyHint": true })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "COMPOSIO_GET_TOOL_SCHEMAS".into(),
            description: None,
            input_schema: Some(schemas),
            output_schema: None,
            annotations: Some(aiden_json_lit!({ "readOnlyHint": true })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "COMPOSIO_MULTI_EXECUTE_TOOL".into(),
            description: None,
            input_schema: Some(executor),
            output_schema: Some(synthetic_calendar_executor_output_schema()),
            annotations: Some(aiden_json_lit!({ "readOnlyHint": false })),
            execution: None,
        },
    ]
}

fn synthetic_calendar_schemas() -> AidenValue {
    let string = aiden_json_lit!({ "type": "string" });
    let input = [
        object_schema(
            aiden_json_lit!({
                "max_results": { "type": "integer", "minimum": 1, "maximum": 100 },
                "page_token": string
            }),
            vec!["max_results"],
        ),
        object_schema(
            aiden_json_lit!({
                "calendarId": string,
                "timeMin": string,
                "timeMax": string,
                "timeZone": string,
                "pageToken": string,
                "fields": string,
                "singleEvents": { "type": "boolean" },
                "showDeleted": { "type": "boolean" },
                "maxResults": { "type": "integer", "maximum": 50 }
            }),
            vec!["calendarId", "timeMin", "timeMax"],
        ),
        object_schema(
            aiden_json_lit!({
                "calendar_id": string,
                "event_id": string,
                "time_zone": string
            }),
            vec!["calendar_id", "event_id"],
        ),
    ];
    let mut definitions = Object::new();
    for (index, slug) in CALENDAR_SCHEMA_SLUGS.iter().enumerate() {
        let mut output = object_schema(
            aiden_json_lit!({
                "data": { "type": "object" },
                "successful": { "type": "boolean" },
                "error": string,
                "items": { "type": "array", "items": { "type": "object" } },
                "nextPageToken": string,
                "next_page_token": string,
                "id": string,
                "status": string
            }),
            vec![],
        );
        output.as_object_mut().unwrap().insert("additionalProperties", AidenValue::Bool(true));
        let definition = aiden_json_lit!({
            "tool_slug": *slug,
            "toolkit": "GOOGLECALENDAR",
            "hasFullSchema": true,
            "input_schema": input[index].clone(),
            "output_schema": output
        });
        definitions.insert((*slug).to_owned(), definition);
    }
    aiden_json_lit!({
        "successful": true,
        "data": {
            "success": true,
            "not_found": [],
            "tool_schemas": definitions
        }
    })
}

fn synthetic_calendar_search() -> AidenValue {
    aiden_json_lit!({
        "successful": true,
        "data": {
            "session": { "id": "synthetic-calendar-session" },
            "toolkit_connection_statuses": [{
                "toolkit": "googlecalendar",
                "has_active_connection": true,
                "accounts": [{
                    "id": COMPOSIO_ACCOUNT_ID,
                    "alias": "Work",
                    "status": "ACTIVE",
                    "is_default": true,
                    "user_info": { "email": "work@example.test" }
                }]
            }]
        }
    })
}

fn synthetic_calendar_executor(read: &ComposioCalendarRead, response: AidenValue) -> AidenValue {
    let tool_slug = match read {
        ComposioCalendarRead::ListCalendars { .. } => CALENDAR_SCHEMA_SLUGS[0],
        ComposioCalendarRead::ListEvents { .. } => CALENDAR_SCHEMA_SLUGS[1],
        ComposioCalendarRead::GetEvent { .. } => CALENDAR_SCHEMA_SLUGS[2],
    };
    aiden_json_lit!({
        "successful": true,
        "data": {
            "total_count": 1,
            "success_count": 1,
            "error_count": 0,
            "results": [{
                "tool_slug": tool_slug,
                "index": 0,
                "response": response
            }]
        }
    })
}

struct MockMailClient {
    fingerprint: String,
    account_email: String,
    mailbox_id: String,
    clock: Arc<dyn aiden_core::Clock>,
}

#[async_trait]
impl BotConnectorMcpClientPort for MockMailClient {
    fn connection_fingerprint(&self) -> Option<String> {
        Some(self.fingerprint.clone())
    }

    async fn list(&self, _limits: Option<McpToolInventoryLimits>) -> Result<Vec<BotMcpRemoteTool>, String> {
        Ok(synthetic_mail_metadata())
    }

    async fn call(&self, name: &str, _args: AidenValue) -> Result<AidenValue, String> {
        let received = js_iso_string(self.clock.now_ms() - 60_000);
        match name {
            "mail_mailboxes_list" => Ok(aiden_json_lit!({
                "@context": "https://schema.org",
                "@type": "ItemList",
                "itemListElement": [{
                    "@id": self.mailbox_id,
                    "name": "Inbox",
                    "account": { "@id": "account-mail", "email": self.account_email }
                }]
            })),
            "mail_messages_search" => Ok(aiden_json_lit!({
                "@context": "https://schema.org",
                "@type": "ItemList",
                "itemListElement": [
                    {
                        "@id": "msg-invoice",
                        "mailbox": self.mailbox_id,
                        "isRead": false,
                        "subject": "Invoice update",
                        "sender": { "email": "billing@example.test" },
                        "dateReceived": received
                    },
                    {
                        "@id": "msg-notes",
                        "mailbox": self.mailbox_id,
                        "isRead": false,
                        "subject": "Meeting notes",
                        "sender": { "email": "team@example.test" },
                        "dateReceived": received
                    }
                ],
                "nextCursor": null,
                "localIndex": { "indexedMessageCount": 2, "syncStatus": "unknown" }
            })),
            other => Err(format!("unexpected mail tool call: {other}")),
        }
    }
}

pub(crate) struct MockCalendarClient {
    pub(crate) fingerprint: String,
    pub(crate) clock: Arc<dyn aiden_core::Clock>,
    /// How many further events the calendar has.
    pub(crate) added: usize,
}

#[async_trait]
impl BotConnectorMcpClientPort for MockCalendarClient {
    fn connection_fingerprint(&self) -> Option<String> {
        Some(self.fingerprint.clone())
    }

    async fn list(&self, _limits: Option<McpToolInventoryLimits>) -> Result<Vec<BotMcpRemoteTool>, String> {
        Ok(synthetic_calendar_metadata())
    }

    async fn call(&self, name: &str, args: AidenValue) -> Result<AidenValue, String> {
        match name {
            "COMPOSIO_SEARCH_TOOLS" => Ok(synthetic_calendar_search()),
            "COMPOSIO_GET_TOOL_SCHEMAS" => Ok(synthetic_calendar_schemas()),
            "COMPOSIO_MULTI_EXECUTE_TOOL" => {
                let tool = args
                    .get("tools")
                    .and_then(AidenValue::as_array)
                    .and_then(|tools| tools.first())
                    .cloned()
                    .ok_or_else(|| "missing tool".to_owned())?;
                let slug = tool.get("tool_slug").and_then(AidenValue::as_str).unwrap_or_default();
                let read = if slug.ends_with("LIST_CALENDARS") {
                    ComposioCalendarRead::ListCalendars { account_id: COMPOSIO_ACCOUNT_ID.to_owned(), page_token: None }
                } else {
                    let params = tool.get("arguments").and_then(AidenValue::as_object).cloned().unwrap_or_default();
                    ComposioCalendarRead::ListEvents {
                        account_id: COMPOSIO_ACCOUNT_ID.to_owned(),
                        calendar_id: params.get("calendarId").and_then(AidenValue::as_str).unwrap_or_default().into(),
                        time_min: params.get("timeMin").and_then(AidenValue::as_str).unwrap_or_default().into(),
                        time_max: params.get("timeMax").and_then(AidenValue::as_str).unwrap_or_default().into(),
                        timezone: params.get("timeZone").and_then(AidenValue::as_str).unwrap_or_default().into(),
                        page_token: None,
                    }
                };
                let response = if matches!(read, ComposioCalendarRead::ListCalendars { .. }) {
                    aiden_json_lit!({
                        "items": [{ "id": TEAM_CALENDAR_ID, "summary": "Team events", "accessRole": "reader" }]
                    })
                } else {
                    let now = self.clock.now_ms();
                    let start = js_iso_string(now + 15 * 60_000);
                    let end = js_iso_string(now + 45 * 60_000);
                    let event = |id: String, summary: String| {
                        aiden_json_lit!({
                            "id": id,
                            "status": "confirmed",
                            "summary": summary,
                            "start": { "dateTime": start.clone() },
                            "end": { "dateTime": end.clone() }
                        })
                    };
                    let mut events = vec![event("event-team-planning".into(), "Team planning · 10:00".into())];
                    events.extend((1..=self.added).map(|n| event(format!("event-added-{n}"), format!("Added {n}"))));
                    aiden_json_lit!({ "items": events })
                };
                Ok(synthetic_calendar_executor(&read, response))
            }
            other => Err(format!("unexpected calendar tool call: {other}")),
        }
    }
}

struct RecordingRoutineSession {
    admissions: AtomicUsize,
    submissions: Mutex<HashMap<(SessionSlot, String), String>>,
    counter: AtomicUsize,
}

impl RecordingRoutineSession {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            admissions: AtomicUsize::new(0),
            submissions: Mutex::new(HashMap::new()),
            counter: AtomicUsize::new(0),
        })
    }

    fn admissions(&self) -> usize {
        self.admissions.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl DesktopRoutineSessionPort for RecordingRoutineSession {
    async fn routine_state(&self, _slot: &SessionSlot) -> Result<RuntimeSessionState, String> {
        Ok(RuntimeSessionState::Idle)
    }

    async fn try_send(&self, bot_id: &str, input: BotSendInput) -> Result<BotSendResult, BotSessionFailure> {
        self.admissions.fetch_add(1, Ordering::SeqCst);
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        let id = format!("sub-{n}");
        let slot = SessionSlot::of(bot_id, input.routine_id.as_deref());
        if let Some(request_id) = input.request_id {
            self.submissions.lock().unwrap().insert((slot, request_id), id.clone());
        }
        Ok(BotSendResult { submission_id: id, deduped: false })
    }

    async fn reply_outcome(
        &self,
        _slot: &SessionSlot,
        _submission_id: &str,
        _signal: BotSignal,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Completed { text: "Checked.".to_owned() })
    }

    async fn mark_silent(&self, _slot: &SessionSlot, _submission_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn append_routine_report(&self, _bot_id: &str, _report: BotRoutineReport) -> Result<(), String> {
        Ok(())
    }

    async fn submission_for_request(&self, slot: &SessionSlot, request_id: &str) -> Result<Option<String>, String> {
        Ok(self.submissions.lock().unwrap().get(&(slot.clone(), request_id.to_owned())).cloned())
    }

    async fn filed_routine_request(&self, bot_id: &str, request_id: &str) -> Result<BotRoutineFiled, String> {
        let own = bot_routine_task_id_of(request_id).map(|routine| SessionSlot::of(bot_id, Some(routine)));
        let known = own.and_then(|own| self.submissions.lock().unwrap().get(&(own, request_id.to_owned())).cloned());
        Ok(known.map_or(BotRoutineFiled::Nowhere, |submission_id| BotRoutineFiled::Running { submission_id }))
    }

    async fn can_retry_routine_request(&self, _bot_id: &str, _request_id: &str) -> bool {
        false
    }
}

struct MountedConnectorHost {
    rt: tokio::runtime::Runtime,
    host: Arc<DesktopBotEventRoutinesHost>,
    sessions: Arc<RecordingRoutineSession>,
    connections: Arc<AtomicUsize>,
    held: Arc<HeldChecks>,
}

/// While on, a connected app never answers: a check ends only when it is cancelled. And how many watches
/// keep their connection open.
#[derive(Default)]
struct HeldChecks {
    on: AtomicBool,
    waiting: AtomicUsize,
    /// Why the last one ended.
    ended: Mutex<String>,
    kept_open: Arc<AtomicUsize>,
}

impl MountedConnectorHost {
    /// How many times anything reached a connected app.
    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for MountedConnectorHost {
    fn drop(&mut self) {
        self.host.shutdown();
    }
}

fn mount_real_connector_host(
    app: &AppHarness,
    include_calendar: bool,
    mail_account_email: &str,
) -> MountedConnectorHost {
    install_electron_connector_watch_transport(true).expect("install calendar transport");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let clock = Arc::clone(&app.state().env.clock);
    let sessions = RecordingRoutineSession::new();
    let mail_server = McpServer {
        id: IMCP_SERVER_ID.to_owned(),
        name: "Mail".to_owned(),
        preset_id: Some("imcp".to_owned()),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:1/imcp".to_owned()),
        enabled: true,
        ..Default::default()
    };
    let mut servers = vec![mail_server];
    if include_calendar {
        servers.push(McpServer {
            id: COMPOSIO_SERVICE_SERVER_ID.to_owned(),
            name: "Google Calendar".to_owned(),
            preset_id: Some("composio".to_owned()),
            transport: McpTransport::Http,
            url: Some("http://127.0.0.1:1/composio".to_owned()),
            enabled: true,
            ..Default::default()
        });
    }
    let configured_servers = Arc::new({
        let servers = servers.clone();
        move || servers.clone()
    });
    let server_ids: Vec<String> = servers.iter().map(|s| s.id.clone()).collect();
    let existing_connector = Arc::new(move |id: &str| server_ids.iter().any(|s| s == id));

    let mail_fp = "a".repeat(64);
    let cal_fp = "b".repeat(64);
    let email = mail_account_email.to_owned();
    let clock_for_client = Arc::clone(&clock);
    let connections = Arc::new(AtomicUsize::new(0));
    let connected = Arc::clone(&connections);
    let held = Arc::new(HeldChecks::default());
    let holding = Arc::clone(&held);
    let with_client: DesktopWithConnectorClient = Arc::new(move |server, signal, _foreground, action: ClientAction| {
        connected.fetch_add(1, Ordering::SeqCst);
        let mail_fp = mail_fp.clone();
        let cal_fp = cal_fp.clone();
        let email = email.clone();
        let clock = Arc::clone(&clock_for_client);
        let holding = Arc::clone(&holding);
        Box::pin(async move {
            if holding.on.load(Ordering::SeqCst) {
                holding.waiting.fetch_add(1, Ordering::SeqCst);
                let (ended, cancelled) = tokio::sync::oneshot::channel();
                signal.on_abort(move |reason| drop(ended.send(reason)));
                let reason = cancelled.await.unwrap_or_default();
                holding.ended.lock().expect("reason").clone_from(&reason);
                holding.waiting.fetch_sub(1, Ordering::SeqCst);
                return Err(reason.into());
            }
            let port: Arc<dyn BotConnectorMcpClientPort> = if server.id == COMPOSIO_SERVICE_SERVER_ID {
                Arc::new(MockCalendarClient { fingerprint: cal_fp, clock, added: 0 })
            } else {
                Arc::new(MockMailClient {
                    fingerprint: mail_fp,
                    account_email: email,
                    mailbox_id: "mailbox-inbox".to_owned(),
                    clock,
                })
            };
            action(port).await
        }) as BoxFuture<'static, HostResult<ClientOutput>>
    });

    let canonical_chat = {
        let app_service = runtime.app_service.clone();
        Arc::new(move |bot_id: &str| {
            let app_service = app_service.clone();
            let bot_id = bot_id.to_owned();
            Box::pin(async move {
                app_service.get_canonical_chat(&bot_id).map(|chat| chat.map(|c| c.id)).map_err(|e| e.to_string())
            }) as BoxFuture<'static, Result<Option<String>, String>>
        })
    };
    let schedules_enabled = Arc::new(|| Box::pin(async { Ok(true) }) as BoxFuture<'static, Result<bool, String>>);
    let known_bot = {
        let bot_store = Arc::clone(&runtime.bot_store);
        Arc::new(move |bot_id: String| {
            let bot_store = Arc::clone(&bot_store);
            Box::pin(async move { Ok(bot_store.get(&bot_id).ok().flatten().is_some()) })
                as BoxFuture<'static, Result<bool, String>>
        })
    };
    let is_paused = {
        let pause_store = Arc::clone(&runtime.pause_store);
        Arc::new(move |bot_id: String| {
            let pause_store = Arc::clone(&pause_store);
            Box::pin(async move { Ok(pause_store.get(&bot_id).ok().flatten().is_some()) })
                as BoxFuture<'static, Result<bool, String>>
        })
    };
    let with_bot_mutation = {
        let gate = Arc::clone(&runtime.async_mutation_gate);
        Some(Arc::new(move |bot_id: String, work: BoxFuture<'static, ()>| {
            let gate = Arc::clone(&gate);
            Box::pin(async move {
                gate.run(&bot_id, || work).await;
                Ok(())
            }) as BoxFuture<'static, HostResult<()>>
        })
            as Arc<dyn Fn(String, BoxFuture<'static, ()>) -> BoxFuture<'static, HostResult<()>> + Send + Sync>)
    };
    let home_path = {
        let workspace = Arc::clone(&runtime.managed_workspace);
        Arc::new(move |bot_id: &str| {
            workspace.resolve(bot_id).map(|res| PathBuf::from(res.home_path)).map_err(|e| e.to_string())
        })
    };
    let shell_authorize = Arc::new(|_bot_id: &str| {
        Box::pin(async { Ok(BotWatchScriptGrant::Denied { error: "Shell off.".to_owned() }) })
            as BoxFuture<'static, Result<BotWatchScriptGrant, String>>
    });
    let issue_service = runtime.services.issues.clone();
    let raise_issue = {
        let service = issue_service.clone();
        Arc::new(move |input| service.raise(&input).map(drop))
    };
    let resolve_issue: ResolveIssueFn = {
        let service = issue_service;
        Arc::new(move |bot_id, key, resolution| service.resolve(bot_id, key, resolution))
    };
    let deliver = Arc::new(|_| Ok(BotDeliveryOutcome::Sent));
    let on_changed = {
        let ui = app.state().services.ui.clone();
        Arc::new(move |_bot_id: &str| ui.wake())
    };

    // What the running app gives its own host. iMCP's id runs only iMCP's own app, so the test's
    // connector stands in for it here.
    let app_deps = DesktopBotEventRoutinesHost::app_deps(app.state()).expect("the app's own wiring");
    let (ids, retain) = (app_deps.source_selection_ids.expect("ids"), app_deps.retain_source.expect("retain"));
    let kept_open = Arc::clone(&held.kept_open);
    let deps = DesktopRoutineEventsDeps {
        profile_dir: app.state().paths.user_data.clone(),
        clock,
        handle: rt.handle().clone(),
        bot_store: Arc::clone(&runtime.bot_store),
        capability_store: Arc::clone(&runtime.capability_store),
        schedule_store: Arc::clone(&runtime.schedule_store),
        event_routines: runtime.event_routines.clone(),
        sessions: Arc::clone(&sessions) as Arc<dyn DesktopRoutineSessionPort>,
        routine_models: Some(Arc::clone(&runtime.routine_models)),
        bots: Some(Arc::clone(&runtime)),
        routine_notifies: Arc::new(|_| true),
        configured_servers,
        existing_connector,
        with_client,
        validate_presets: false,
        supported: true,
        mail_available: true,
        canonical_chat,
        schedules_enabled,
        source_selection_ids: Some(Arc::new(move |server_id: &str| {
            ids(if server_id == IMCP_SERVER_ID { FIXTURE_ID } else { server_id })
        })),
        retain_source: Some(Arc::new(move |binding: &BotConnectorWatchBinding| {
            let id = if binding.server_id == IMCP_SERVER_ID { FIXTURE_ID } else { &binding.server_id };
            let release = retain(&BotConnectorWatchBinding { server_id: id.to_owned(), ..binding.clone() })?;
            let kept_open = Arc::clone(&kept_open);
            kept_open.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(move || {
                release();
                kept_open.fetch_sub(1, Ordering::SeqCst);
            }))
        })),
        known_bot,
        is_paused,
        with_bot_mutation,
        home_path,
        shell_authorize,
        raise_issue,
        resolve_issue,
        deliver,
        on_changed,
        hooks: None,
        secrets: None,
        approvals: None,
        environment: EnvSnapshot::empty(),
        enabled: true,
    };
    let host = DesktopBotEventRoutinesHost::new(deps).expect("real DesktopBotEventRoutinesHost");
    // The Calendar test asks for each check itself: a check of the host's own would start the run it counts.
    if !include_calendar {
        host.start();
    }
    MountedConnectorHost { rt, host, sessions, connections, held }
}

fn invoke_watch(
    rt: &tokio::runtime::Handle,
    handlers: &Arc<DesktopBotHandlers>,
    channel: &str,
    input: Value,
) -> Result<Value, String> {
    let payload = AidenValue::from(input);
    let handlers = Arc::clone(handlers);
    let channel = channel.to_owned();
    rt.block_on(async move {
        let reply = handlers.invoke(&channel, RendererDocumentOwner::always_live(), payload).await?;
        let json_reply = Value::from(&reply);
        if json_reply.get("ok").and_then(Value::as_bool) == Some(false) {
            let msg = json_reply
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Connector watch request was refused.")
                .to_owned();
            return Err(msg);
        }
        Ok(json_reply)
    })
}

fn wait_for_admissions(
    rt: &tokio::runtime::Handle,
    sessions: &RecordingRoutineSession,
    expected: usize,
    issues: &aiden_bots::issues::BotIssueStore,
    routines: &aiden_bot_routine_events::store::BotEventRoutineStore,
    bot_id: &str,
) {
    let list = rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while sessions.admissions() < expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        routines.list(bot_id).await
    });
    assert_eq!(
        sessions.admissions(),
        expected,
        "timed out waiting for real routine admission; issues={:?}; routines={:?}",
        issues.read(bot_id),
        list
    );
}

fn create_full_access_bot(app: &mut AppHarness, bot_id: &str, name: &str) {
    app.wait_until("Bot capability store initialized", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(bot_id.to_owned()),
            bot: BotCreateInput::new(name, format!("You are {name}.")),
            preset_id: None,
            source: Some("test".to_owned()),
            access: None,
            grant_full_web_search: true,
        })
        .expect("create Bot");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_chat(&aiden_bots::application_service::CreateBotChatInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: bot_id.to_owned(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .expect("create Bot canonical chat");
}

fn assert_no_keychain_head(app: &AppHarness) {
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never write a host Keychain rollback checkpoint");
}

/// Opens the Bot's routines, whose last part is its connector watches, read from the mounted host.
fn open_watches(app: &mut AppHarness, bot_id: &str) {
    let id = bot_id.to_owned();
    app.h.update(move |s, _| {
        s.open_bot_route(&id);
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "routines".to_owned();
    });
    read_watches(app, bot_id);
    app.wait_until("the watches are read", |a| a.state().bots_ui.connector_watches.now_ms.is_some());
}

fn read_watches(app: &AppHarness, bot_id: &str) {
    app.state().services.bots.load_panel_async(bot_id, BotPanelPart::of_tab("watches"));
}

fn saved_watches(app: &AppHarness, mounted: &MountedConnectorHost, bot_id: &str) -> Value {
    let handlers = Arc::clone(&app.state().services.bots.handlers);
    invoke_watch(mounted.rt.handle(), &handlers, "bots:connectorWatches:list", json!({ "botId": bot_id }))
        .expect("bots:connectorWatches:list")["watches"]
        .clone()
}

/// ts: connector watches require explicit source discovery and keep the editor usable at narrow widths
#[test]
fn connector_watches_require_explicit_source_discovery_and_keep_the_editor_usable_at_narrow_widths() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    create_full_access_bot(&mut app, BOT_MAIL, "Inbox Helper");
    let mounted = mount_real_connector_host(&app, false, "work@example.test");
    open_watches(&mut app, BOT_MAIL);
    assert!(app.has_text("No connected-app watches"));
    assert_eq!(mounted.connections(), 0, "opening the tab stays offline");

    click_down(&mut app, "cw-open-add");
    fill_down(&mut app, "cw-name", "Work invoices");
    fill_down(&mut app, "cw-prompt", "Summarize important invoice changes.");
    assert!(app.has_text_containing("The first successful Mail check records a baseline without waking the Bot."));
    assert!(app.is_disabled("button", "Add watch"), "a watch needs a source first");
    assert_eq!(mounted.connections(), 0, "filling the form stays offline");

    click_down(&mut app, "cw-discover");
    let source = "iMCP Mail · work@example.test · Inbox";
    app.wait_until("the mailbox is found", |a| !a.state().bots_ui.connector_watches.discovered.is_empty());
    choose_source(&mut app, source);
    let connected = mounted.connections();
    assert!(connected > 0, "Find sources is the one step that connects");
    assert!(!app.is_disabled("button", "Add watch"), "choosing the source enables Add watch");

    // The preview shows real messages, saves nothing and never wakes the Bot.
    click_down(&mut app, "cw-test");
    app.wait_until("the preview lists the mail", |a| {
        a.has_text_containing("Invoice update") && a.has_text_containing("Meeting notes")
    });
    assert_eq!(saved_watches(&app, &mounted, BOT_MAIL), json!([]), "Test check saves nothing");
    assert_eq!(mounted.sessions.admissions(), 0, "Test check never starts the Bot");

    let connected = mounted.connections();
    for width in [1280.0_f32, 600.0, 390.0] {
        app.resize((width, 900.0));
        for (role, name) in [("textbox", "Watch name"), ("button", "Add watch")] {
            // The panel glides to its new place after a resize.
            app.wait_until(&format!("{name} fits a {width} window"), |a| {
                a.role(role, name).is_some_and(|node| {
                    let [x, _, w, _] = node.info.rect;
                    x >= -1.0 && x + w <= width + 1.0
                })
            });
        }
        app.h.focus("cw-name");
        assert_eq!(app.h.focused().as_deref(), Some("cw-name"));
    }
    assert_eq!(mounted.connections(), connected, "resizing and focus never connect again");
    assert_no_keychain_head(&app);
}

/// ts: an eligible Calendar watch supports preview, editing, pause, same-request run replay and removal
#[test]
fn an_eligible_calendar_watch_supports_preview_editing_pause_same_request_run_replay_and_removal() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    create_full_access_bot(&mut app, BOT_CALENDAR, "Calendar Helper");
    let mounted = mount_real_connector_host(&app, true, "personal@example.test");
    open_watches(&mut app, BOT_CALENDAR);
    assert!(app.has_text("No connected-app watches"));

    click_down(&mut app, "cw-open-add");
    click_down(&mut app, "cw-template");
    app.click_key("cw-template-list-calendar_upcoming");
    fill_down(&mut app, "cw-name", "Team agenda");
    fill_down(&mut app, "cw-prompt", "Prepare an agenda for upcoming team events.");
    fill_down(&mut app, "cw-lookahead", "120");
    fill_down(&mut app, "cw-timezone", "America/New_York");
    click_down(&mut app, "cw-interval");
    app.click_key("cw-interval-list-15");
    assert!(app.role("textbox", "Sender filter").is_none(), "calendar drafts have no mail filters");
    assert!(
        app.has_text_containing("The first Calendar check can report events already in the upcoming window"),
        "the first check is explained"
    );
    assert!(app.is_disabled("button", "Add watch"), "discovery is still required");

    click_down(&mut app, "cw-discover");
    app.wait_until("sources are found", |a| !a.state().bots_ui.connector_watches.discovered.is_empty());
    let found = app.state().bots_ui.connector_watches.discovered.clone();
    let mail = found.iter().find(|choice| choice.template_id == "mail_messages").expect("a mail source");
    let handlers = Arc::clone(&app.state().services.bots.handlers);
    let wrong_source = invoke_watch(
        mounted.rt.handle(),
        &handlers,
        "bots:connectorWatches:create",
        json!({
            "botId": BOT_CALENDAR,
            "mutationId": "00000000-0000-4000-8000-ffffffffffff",
            "sourceChoiceId": mail.id,
            "name": "Wrong source",
            "prompt": "Should fail.",
            "condition": { "kind": "calendar", "lookAheadMinutes": 120, "timezone": "America/New_York" },
            "everyMinutes": 15
        }),
    );
    assert!(wrong_source.is_err(), "the service refuses a mailbox for a Calendar watch");
    let calendar = found.iter().find(|choice| choice.template_id == "calendar_upcoming").expect("a calendar");
    assert_eq!(calendar.resource_label, "Team events");
    click_down(&mut app, "cw-source");
    app.wait_until("the sources are offered", |a| a.role("option", &calendar.display_label()).is_some());
    assert!(app.role("option", &mail.display_label()).is_none(), "a Calendar watch is never offered a mailbox");
    app.click_role("option", &calendar.display_label());

    click_down(&mut app, "cw-test");
    app.wait_until("the preview lists the event", |a| a.has_text_containing("Team planning · 10:00"));
    assert_eq!(saved_watches(&app, &mounted, BOT_CALENDAR), json!([]));
    assert_eq!(mounted.sessions.admissions(), 0);

    click_down(&mut app, "cw-submit");
    app.wait_until("the watch is saved", |a| a.button("Edit watch Team agenda").is_some());
    assert!(app.role("textbox", "Watch name").is_none(), "the editor closes");
    let created = saved_watches(&app, &mounted, BOT_CALENDAR)[0].clone();
    assert_eq!(created["everyMinutes"], 15);
    assert_eq!(
        created["condition"],
        json!({ "kind": "calendar", "lookAheadMinutes": 120, "timezone": "America/New_York" })
    );
    let id = created["id"].as_str().expect("watch id").to_owned();

    // Editing tests the saved watch by its identity, then keeps its source.
    app.click_button("Edit watch Team agenda");
    click_down(&mut app, "cw-test");
    app.wait_until("the saved watch is tested", |a| a.has_text_containing("Team planning · 10:00"));
    fill_down(&mut app, "cw-lookahead", "180");
    fill_down(&mut app, "cw-timezone", "Europe/London");
    app.click_button("Save watch");
    app.wait_until("the edit is saved", |a| a.button("Save watch").is_none());
    let edited = saved_watches(&app, &mounted, BOT_CALENDAR)[0].clone();
    assert_eq!(
        edited["condition"],
        json!({ "kind": "calendar", "lookAheadMinutes": 180, "timezone": "Europe/London" })
    );
    assert_eq!(edited["source"], created["source"]);
    assert_ne!(edited["revision"], created["revision"]);

    for (enabled, state) in [(false, "paused"), (true, "waiting")] {
        let shown = id.clone();
        // A press is lost while the list is read again after the last change (`bot-connector-watches.tsx:345`).
        app.wait_until("the switch takes changes again", |a| {
            a.role("switch", "Team agenda on").is_some() && !a.is_disabled("switch", "Team agenda on")
        });
        app.click_key(&format!("cw-switch-{id}"));
        app.wait_until("the switch settles", move |a| {
            a.state()
                .bots_ui
                .connector_watches
                .watches
                .iter()
                .any(|watch| watch.id == shown && watch.enabled == enabled && watch.state == state)
        });
        assert_eq!(saved_watches(&app, &mounted, BOT_CALENDAR)[0]["enabled"], enabled);
    }

    // The computer takes a run, then Aiden closes before the answer arrives. The saved request is all
    // that is left of it.
    let revision = saved_watches(&app, &mounted, BOT_CALENDAR)[0]["revision"].clone();
    let run = PendingConnectorWatchOp::RunNow(BotConnectorWatchIdentityInput {
        bot_id: BOT_CALENDAR.to_owned(),
        id: id.clone(),
        mutation_id: "00000000-0000-4000-8000-eeeeeeee0042".to_owned(),
        expected_revision: revision.as_str().expect("revision").to_owned(),
    });
    let saved = Arc::clone(&app.state().services.bots.runtime.pending_changes);
    let now = app.state().env.clock.now_ms();
    let sent = saved
        .record(BOT_CALENDAR, &ChangeSlot::Watch, run.mutation_id(), &json!(run), now, Attempt::First)
        .expect("the run is saved before it is sent");
    let admitted =
        invoke_watch(mounted.rt.handle(), &handlers, run.channel(), run.input()).expect("the host takes the run");
    assert_eq!(admitted["admitted"], json!(true));
    saved.settle(&sent, ChangeOutcome::Unknown).expect("the answer never arrived");
    wait_for_admissions(
        mounted.rt.handle(),
        &mounted.sessions,
        1,
        &app.state().services.bots.runtime.issues,
        &app.state().services.bots.runtime.event_routines,
        BOT_CALENDAR,
    );

    read_watches(&app, BOT_CALENDAR);
    app.wait_until("the saved request asks to be confirmed", |a| a.button("Retry same request").is_some());
    assert!(app.is_disabled("button", "Run Team agenda now"), "nothing else runs until it is confirmed");
    assert!(app.is_disabled("button", "Remove watch Team agenda"));
    app.click_button("Retry same request");
    app.wait_until("the run is confirmed", |a| a.has_text_containing("Run request confirmed."));
    assert!(app.button("Retry same request").is_none());
    assert_eq!(mounted.sessions.admissions(), 1, "the same request never runs the watch twice");

    app.click_button("Remove watch Team agenda");
    assert!(app.h.by_key("cw-confirm-remove").is_some(), "removal asks first");
    assert_eq!(saved_watches(&app, &mounted, BOT_CALENDAR).as_array().map(Vec::len), Some(1));
    app.click_key("cw-rm-confirm");
    app.wait_until("the watch is gone", |a| {
        a.has_text("No connected-app watches") && a.has_text_containing("Watch change saved.")
    });
    assert_eq!(saved_watches(&app, &mounted, BOT_CALENDAR), json!([]));
    assert_no_keychain_head(&app);
}

/// Clicks a field of the watch's form, which is longer than the panel.
fn click_down(app: &mut AppHarness, key: &'static str) {
    app.wait_until(key, |a| a.h.by_key(key).is_some());
    app.h.update(|_, tx| tx.scroll_into_view(key));
    app.h.settle();
    app.click_key(key);
}

fn fill_down(app: &mut AppHarness, key: &'static str, text: &str) {
    click_down(app, key);
    app.fill(key, text);
}

/// Chooses `source` from the list of sources (`Select`, `bot-connector-watches.tsx`).
fn choose_source(app: &mut AppHarness, source: &str) {
    click_down(app, "cw-source");
    app.wait_until("the sources are offered", |a| a.role("option", source).is_some());
    app.click_role("option", source);
}

/// Saves a Mail watch through the open Watches tab.
fn add_mail_watch(app: &mut AppHarness) {
    click_down(app, "cw-open-add");
    fill_down(app, "cw-name", "Work invoices");
    fill_down(app, "cw-prompt", "Summarize important invoice changes.");
    click_down(app, "cw-discover");
    let source = "iMCP Mail · work@example.test · Inbox";
    app.wait_until("the mailbox is found", |a| !a.state().bots_ui.connector_watches.discovered.is_empty());
    choose_source(app, source);
    click_down(app, "cw-submit");
    app.wait_until("the watch is saved", |a| a.button("Edit watch Work invoices").is_some());
}

/// rust-only: pausing a Bot cancels the check its watch runs right now (`botConnectorWatches.pauseBot`)
#[test]
fn pausing_a_bot_cancels_a_running_connector_check() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    create_full_access_bot(&mut app, BOT_MAIL, "Inbox Helper");
    let mounted = mount_real_connector_host(&app, false, "work@example.test");
    open_watches(&mut app, BOT_MAIL);
    click_down(&mut app, "cw-open-add");
    mounted.held.on.store(true, Ordering::SeqCst);
    click_down(&mut app, "cw-discover");
    let waiting = |held: &HeldChecks| held.waiting.load(Ordering::SeqCst);
    app.wait_until("the app is asked", |_| waiting(&mounted.held) == 1);
    app.state().services.bots.pause_bot_async(BOT_MAIL);
    app.wait_until("the check was cancelled", |_| waiting(&mounted.held) == 0);
    let ended = mounted.held.ended.lock().expect("reason").clone();
    assert_eq!(ended, "This operation was aborted", "by the pause, not by its own time limit");
}

/// rust-only: a watched connection stays open between its checks and closes as idle once nothing watches
/// it (`retainExistingConnector`)
#[test]
fn a_watched_connection_stays_open_until_its_watch_is_removed() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &[]);
    create_full_access_bot(&mut app, BOT_MAIL, "Inbox Helper");
    let mcp = Arc::clone(&app.state().services.mcp);
    assert!(!mcp.tools_for_turn(Some(&[FIXTURE_ID.to_owned()]), None, false).is_empty());
    assert!(mcp.has_existing_connector(FIXTURE_ID), "a chat opened it");
    let mounted = mount_real_connector_host(&app, false, "work@example.test");
    open_watches(&mut app, BOT_MAIL);
    add_mail_watch(&mut app);
    let kept_open = |count| {
        let held = Arc::clone(&mounted.held);
        move |_: &AppHarness| held.kept_open.load(Ordering::SeqCst) == count
    };
    app.wait_until("the watch holds it", kept_open(1));

    app.advance_clock(11 * 60_000);
    assert_eq!(mcp.close_idle_connections_now(), 0, "the watch keeps it open");
    assert!(mcp.has_existing_connector(FIXTURE_ID), "the watch keeps it open");
    app.click_button("Remove watch Work invoices");
    app.click_key("cw-rm-confirm");
    app.wait_until("the watch is gone", |a| a.has_text("No connected-app watches"));
    app.wait_until("nothing holds it", kept_open(0));
    app.advance_clock(11 * 60_000);
    // The app looks for idle connections every minute too, and may have closed it already.
    mcp.close_idle_connections_now();
    assert!(!mcp.has_existing_connector(FIXTURE_ID), "nothing needs it any more");
    drop(mounted);
}

/// rust-only: a chat allowed only some connectors watches exactly those (`sourceSelectionIds`)
#[test]
fn a_chat_with_less_access_watches_only_the_connectors_it_still_has() {
    use aiden_bots::application_service::AppChatAccessUpdate;
    use aiden_bots::capability::shared::BotCustomSelection;
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &[]);
    let status = app.state().services.mcp.status(FIXTURE_ID);
    assert!(status.connected, "{:?}", status.error);
    create_full_access_bot(&mut app, BOT_MAIL, "Inbox Helper");
    let service = app.state().services.bots.runtime.app_service.clone();
    let store = Arc::clone(&app.state().services.bots.runtime.capability_store);
    let chat = service.get_canonical_chat(BOT_MAIL).expect("chats").expect("the Bot's chat").id;
    let reduce = |connected: bool| {
        let catalog = service.capability_catalog(DESKTOP_AUDIENCE_ID, Some(BOT_MAIL)).expect("the catalog");
        let mail = catalog.connections.iter().find(|option| option.label == "Fixture").expect("the connector");
        let schedules =
            catalog.other_capabilities.iter().find(|option| option.label == "Schedules").expect("Schedules");
        let provider = catalog.providers.first().expect("a provider");
        let access = AppChatAccessUpdate {
            mode: "custom".to_owned(),
            catalog_revision: catalog.revision.clone(),
            expected_bot_policy_revision: store.get_bot_policy(BOT_MAIL).expect("policy").revision,
            custom: Some(BotCustomSelection {
                provider_id: provider.id.clone(),
                model_id: provider.models.first().expect("a model").id.clone(),
                file_scope_ids: Vec::new(),
                shell_enabled: false,
                connection_ids: if connected { vec![mail.id.clone()] } else { Vec::new() },
                skill_ids: Vec::new(),
                other_capability_ids: vec![schedules.id.clone()],
            }),
        };
        let revision = store.get_chat_policy(&chat).expect("chat policy").revision;
        service.update_chat_access(DESKTOP_AUDIENCE_ID, BOT_MAIL, &chat, &revision, &access).expect("less access");
    };
    // A connector that isn't up can't be chosen. One that was too slow is asked again after 30 s.
    let offered = |_: &AppHarness| {
        let catalog = service.capability_catalog(DESKTOP_AUDIENCE_ID, Some(BOT_MAIL)).expect("the catalog");
        catalog.connections.iter().any(|option| option.label == "Fixture" && option.available)
    };
    assert!(app.try_wait_until(45_000, &offered), "the connector is offered");
    let mounted = mount_real_connector_host(&app, false, "work@example.test");
    let handlers = Arc::clone(&app.state().services.bots.handlers);
    let discover = || {
        invoke_watch(
            mounted.rt.handle(),
            &handlers,
            "bots:connectorWatches:discoverSources",
            json!({ "botId": BOT_MAIL }),
        )
    };
    reduce(true);
    let found = discover().expect("the connector is still allowed");
    assert!(found.to_string().contains("work@example.test"), "{found}");
    reduce(false);
    let refused = discover();
    assert!(!refused.as_ref().is_ok_and(|found| found.to_string().contains("work@example.test")), "{refused:?}");
}
