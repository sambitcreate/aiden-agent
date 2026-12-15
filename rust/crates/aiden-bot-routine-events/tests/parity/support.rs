//! Shared synthetic fixtures for the parity tests. Never captured account data or live evidence.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_routine_events::composio_watch_inspection_handler::InspectionDocumentOwner;
use aiden_bot_routine_events::connector_watch_composio::{CALENDAR_SCHEMA_SLUGS, ComposioCalendarRead};
use aiden_bot_routine_events::connector_watch_composio_probe::ComposioWatchProbePage;
use aiden_bot_routine_events::dispatcher::TimerHandle;
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value, json};

pub fn object_schema(properties: Value, required: Vec<&str>) -> Value {
    let mut object = Object::new();
    object.insert("type", Value::from("object"));
    object.insert("properties", properties);
    object.insert("required", Value::Array(required.into_iter().map(Value::from).collect()));
    object.insert("additionalProperties", Value::Bool(false));
    Value::Object(object)
}

pub fn synthetic_calendar_executor_output_schema() -> Value {
    let string = json!({ "type": "string" });
    let result = object_schema(
        json!({
            "tool_slug": string.clone(),
            "index": { "type": "integer" },
            "response": { "type": ["object", "null"] },
            "error": { "type": ["string", "null"] }
        }),
        vec!["tool_slug", "index"],
    );
    let data = object_schema(
        json!({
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
        json!({
            "successful": { "type": "boolean" },
            "error": { "type": ["string", "null"] },
            "data": data
        }),
        vec!["successful", "data"],
    )
}

pub fn synthetic_calendar_metadata() -> Vec<BotMcpRemoteTool> {
    let string = json!({ "type": "string" });
    let search = object_schema(
        json!({
            "queries": {
                "type": "array",
                "items": object_schema(json!({ "use_case": string }), vec!["use_case"]),
                "minItems": 1,
                "maxItems": 1
            },
            "session": object_schema(json!({ "generate_id": { "type": "boolean" } }), vec!["generate_id"])
        }),
        vec!["queries", "session"],
    );
    let schemas = object_schema(
        json!({
            "tool_slugs": { "type": "array", "items": string },
            "include": { "type": "array", "items": { "type": "string", "enum": ["input_schema", "output_schema"] } },
            "session_id": string
        }),
        vec!["tool_slugs"],
    );
    let executor = object_schema(
        json!({
            "tools": {
                "type": "array",
                "minItems": 1,
                "maxItems": 1,
                "items": object_schema(
                    json!({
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
            annotations: Some(json!({ "readOnlyHint": true })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "COMPOSIO_GET_TOOL_SCHEMAS".into(),
            description: None,
            input_schema: Some(schemas),
            output_schema: None,
            annotations: Some(json!({ "readOnlyHint": true })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "COMPOSIO_MULTI_EXECUTE_TOOL".into(),
            description: None,
            input_schema: Some(executor),
            output_schema: Some(synthetic_calendar_executor_output_schema()),
            annotations: Some(json!({ "readOnlyHint": false })),
            execution: None,
        },
    ]
}

pub fn synthetic_calendar_schemas() -> Value {
    let string = json!({ "type": "string" });
    let input = vec![
        object_schema(
            json!({
                "max_results": { "type": "integer", "minimum": 1, "maximum": 100 },
                "page_token": string
            }),
            vec!["max_results"],
        ),
        object_schema(
            json!({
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
            json!({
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
            json!({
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
        output.as_object_mut().unwrap().insert("additionalProperties", Value::Bool(true));
        let definition = json!({
            "tool_slug": *slug,
            "toolkit": "GOOGLECALENDAR",
            "hasFullSchema": true,
            "input_schema": input[index].clone(),
            "output_schema": output
        });
        definitions.insert((*slug).to_string(), definition);
    }
    json!({
        "successful": true,
        "data": {
            "success": true,
            "not_found": [],
            "tool_schemas": definitions
        }
    })
}

pub fn synthetic_calendar_search(account_ids: &[&str]) -> Value {
    let accounts: Vec<Value> = account_ids
        .iter()
        .map(|id| {
            json!({
                "id": *id,
                "alias": "synthetic-alias",
                "status": "ACTIVE",
                "is_default": true,
                "user_info": { "email": "secret-owner@example.test" }
            })
        })
        .collect();
    json!({
        "successful": true,
        "data": {
            "session": { "id": "synthetic-private-session" },
            "toolkit_connection_statuses": [{
                "toolkit": "googlecalendar",
                "has_active_connection": !accounts.is_empty(),
                "accounts": accounts
            }]
        }
    })
}

pub fn synthetic_calendar_executor(read: &ComposioCalendarRead, response: Value, error: Option<&str>) -> Value {
    let tool_slug = match read {
        ComposioCalendarRead::ListCalendars { .. } => CALENDAR_SCHEMA_SLUGS[0],
        ComposioCalendarRead::ListEvents { .. } => CALENDAR_SCHEMA_SLUGS[1],
        ComposioCalendarRead::GetEvent { .. } => CALENDAR_SCHEMA_SLUGS[2],
    };
    let mut result = Object::new();
    result.insert("tool_slug", Value::from(tool_slug));
    result.insert("index", Value::from(0));
    if let Some(error) = error {
        result.insert("error", Value::from(error));
    } else {
        result.insert("response", response);
    }
    json!({
        "successful": true,
        "data": {
            "total_count": 1,
            "success_count": if error.is_some() { 0 } else { 1 },
            "error_count": if error.is_some() { 1 } else { 0 },
            "results": [Value::Object(result)]
        }
    })
}

pub fn synthetic_mail_metadata() -> Vec<BotMcpRemoteTool> {
    let list = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {}
    });
    let search = json!({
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
            annotations: Some(json!({ "readOnlyHint": true, "openWorldHint": false })),
            execution: None,
        },
        BotMcpRemoteTool {
            name: "mail_messages_search".into(),
            description: None,
            input_schema: Some(search),
            output_schema: None,
            annotations: Some(json!({ "readOnlyHint": true, "openWorldHint": false })),
            execution: None,
        },
    ]
}

/// A one-way gate: `wait` returns once `open` was called, whichever comes first.
#[derive(Clone, Default)]
pub struct Gate(tokio_util::sync::CancellationToken);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self) {
        self.0.cancel();
    }

    pub async fn wait(&self) {
        self.0.cancelled().await;
    }
}

type Listener = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct DocumentState {
    destroyed: AtomicBool,
    listener: Mutex<Option<Listener>>,
    listening: Gate,
    detached: AtomicUsize,
}

/// The window document a registered handler was called from.
#[derive(Clone, Default)]
pub struct Document(Arc<DocumentState>);

impl Document {
    pub fn owner(&self) -> InspectionDocumentOwner {
        let (destroyed, listening) = (self.0.clone(), self.0.clone());
        InspectionDocumentOwner {
            is_destroyed: Arc::new(move || destroyed.destroyed.load(Ordering::SeqCst)),
            on_invalidated: Arc::new(move |listener| {
                *listening.listener.lock().unwrap() = Some(listener);
                listening.listening.open();
                let detached = listening.clone();
                Box::new(move || {
                    detached.detached.fetch_add(1, Ordering::SeqCst);
                })
            }),
        }
    }

    /// Waits until a handler listens for the document's end.
    pub async fn listening(&self) {
        self.0.listening.wait().await;
    }

    pub fn close(&self) {
        self.0.destroyed.store(true, Ordering::SeqCst);
        let listener = self.0.listener.lock().unwrap().take().expect("a handler listens to its document");
        listener();
    }

    /// How many listeners were removed again.
    pub fn detached(&self) -> usize {
        self.0.detached.load(Ordering::SeqCst)
    }
}

const CRASH_ROOT: &str = "AIDEN_TEST_CRASH_ROOT";
const SAVED: &str = "SAVED:";

/// The profile folder to work in when this process is the one [`crash_after_save`] kills.
pub fn is_crash_child() -> Option<PathBuf> {
    std::env::var_os(CRASH_ROOT).map(PathBuf::from)
}

/// Reports what the process to be killed has saved, and holds it there.
pub async fn saved_then_hang<T>(event_id: &str) -> T {
    let mut out = std::io::stdout();
    writeln!(out, "\n{SAVED}{event_id}").unwrap();
    out.flush().unwrap();
    std::future::pending().await
}

/// Runs the named test again in its own process, on `root`, and kills it (SIGKILL) as soon as it
/// reports a saved event. Returns that event's id.
pub async fn crash_after_save(test: &str, root: &Path) -> String {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(CRASH_ROOT, root)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let reading = tokio::task::spawn_blocking(move || {
        lines.map_while(Result::ok).find_map(|line| line.strip_prefix(SAVED).map(str::to_owned))
    });
    let saved = tokio::time::timeout(std::time::Duration::from_secs(30), reading).await;
    child.kill().unwrap();
    child.wait().unwrap();
    saved.expect("the process saves its event in time").unwrap().expect("the process reports its event")
}

pub const MIN: i64 = 60_000;
pub const DAY: i64 = 24 * 60 * MIN;
/// `Date.UTC(2026, 9, 27, 12)`.
pub const OCTOBER: i64 = 1_793_102_400_000;

/// Waits for work that has no drain to await.
pub async fn until(check: impl Fn() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the expected work did not happen");
}

/// Lets work that was already started run as far as it can.
pub async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

pub type Fire = Box<dyn FnOnce() + Send>;

struct FakeTimer {
    at: i64,
    fire: Option<Fire>,
}

/// A clock that only moves when told to, and the timers set on it.
#[derive(Clone)]
pub struct Clock {
    pub at: Arc<AtomicI64>,
    timers: Arc<Mutex<Vec<Arc<Mutex<FakeTimer>>>>>,
}

impl Clock {
    pub fn at(at: i64) -> Self {
        Self { at: Arc::new(AtomicI64::new(at)), timers: Arc::default() }
    }

    pub fn now(&self) -> i64 {
        self.at.load(Ordering::SeqCst)
    }

    pub fn pass(&self, ms: i64) {
        self.at.fetch_add(ms, Ordering::SeqCst);
    }

    /// Moves to `to` and fires what is due by then. Timers set by what fires wait for the next call.
    pub fn advance(&self, to: i64) {
        self.at.store(to, Ordering::SeqCst);
        self.fire_due();
    }

    /// Fires every timer that is due; whether there was one.
    pub fn fire_due(&self) -> bool {
        let now = self.now();
        let timers = self.timers.lock().unwrap().clone();
        let due = timers.iter().filter_map(|timer| {
            let mut timer = timer.lock().unwrap();
            if timer.at <= now { timer.fire.take() } else { None }
        });
        let due: Vec<Fire> = due.collect();
        let fired = !due.is_empty();
        for fire in due {
            fire();
        }
        fired
    }

    pub fn set_timer(&self) -> Arc<dyn Fn(Fire, u64) -> TimerHandle + Send + Sync> {
        let clock = self.clone();
        Arc::new(move |fire, ms| {
            let at = clock.now() + i64::try_from(ms).unwrap();
            let timer = Arc::new(Mutex::new(FakeTimer { at, fire: Some(fire) }));
            clock.timers.lock().unwrap().push(timer.clone());
            TimerHandle::new(move || drop(timer.lock().unwrap().fire.take()))
        })
    }
}
