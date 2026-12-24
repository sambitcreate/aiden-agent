//! Desktop MCP Apps host service (`main/services/mcp-apps-main.ts` + `main/handlers/mcp-apps.ts`).
//!
//! Coordinates:
//! - Per-chat durable storage (`aiden_mcp::apps::store::McpAppStore` under `<userData>/mcp-apps/`)
//! - One-time app document registration (`aiden_mcp::apps::document`)
//! - Approval policy (`aiden_extensions::mcp_apps_policy::mcp_app_tool_verdict` + `McpAppApprovalQueue`)
//! - `<mcp_app_context>` turn-note collection for both regular chats and Bot conversations (`bot:<botId>`)
//! - Download writing + macOS `com.apple.quarantine` tagging (`aiden_mcp::download_quarantine`)
//! - Chat deletion cleanup and startup orphan sweep.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_extensions::mcp_apps_policy::{
    McpAppApprovalQueue, McpAppToolCallOutcome, McpAppToolFacts, McpAppToolVerdict, McpAppToolVerdictInput,
    TurnNoteAppContext, mcp_app_tool_verdict, mcp_apps_turn_note,
};
use aiden_mcp::apps::document::register_mcp_app_document;
use aiden_mcp::apps::ledger::{McpAppCallCapture, mcp_app_capture_token, take_mcp_app_call};
use aiden_mcp::apps::store::{McpAppAddInput, McpAppStore, ResolvedMcpAppDocument};
use aiden_mcp::download_quarantine::quarantine_downloaded_file;
use aiden_shared::mcp_apps::{
    McpAppCsp, McpAppDownloadFile, McpAppIndexEntryV1, McpAppToolInfo, McpAppViewV1, ModelContextUpdate,
    fits_mcp_app_data, limits, mcp_app_bot_chat_id, mcp_app_bot_generation_id, mcp_app_tool_callable_by_app,
    normalize_mcp_app_model_context, normalize_mcp_app_tool_result, parse_mcp_app_resource,
};
use serde_json::{Map, Value};

/// Opened app payload handed to the transcript frame (`mcpApps:open`).
#[derive(Debug, Clone)]
pub struct OpenedMcpApp {
    /// One-time `aiden-genui://mcp-app/<token>` URL.
    pub src: String,
    /// Full app view (`tool`, `toolInput`, `toolResult`, `csp`, etc.).
    pub view: McpAppViewV1,
    /// Raw HTML document for the isolated guest (`mcp_app_host_page_url`).
    pub html: String,
}

/// Live server tool descriptor checked before executing an app's `tools/call`.
#[derive(Debug, Clone)]
pub struct LiveAppServerTool {
    /// Remote tool name.
    pub name: String,
    /// Optional human title.
    pub title: Option<String>,
    /// Optional description.
    pub description: Option<String>,
    /// Optional JSON Schema.
    pub input_schema: Option<Map<String, Value>>,
    /// Tool annotations JSON (`readOnlyHint`, etc.).
    pub annotations: Option<aiden_json::Value>,
    /// Tool `_meta` JSON (`ui.visibility`, etc.).
    pub meta: Option<Value>,
    /// Model-facing tool name (`<server>__<tool>`).
    pub agent_tool_name: String,
    /// True if hidden by user configuration (`server.hiddenTools`).
    pub hidden: bool,
}

impl LiveAppServerTool {
    /// Project to [`McpAppToolInfo`].
    pub fn info(&self) -> McpAppToolInfo {
        McpAppToolInfo {
            name: self.name.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
        }
    }
}

/// Desktop MCP Apps service owned by `AppServices`.
pub struct McpAppsService {
    store: Arc<McpAppStore>,
    approvals: Mutex<McpAppApprovalQueue>,
    bot_capture_seq: std::sync::atomic::AtomicU64,
    clock: Arc<dyn aiden_core::Clock>,
}

impl McpAppsService {
    /// Create a service rooted at `<user_data>/mcp-apps`.
    pub fn at(user_data: impl Into<PathBuf>, clock: Arc<dyn aiden_core::Clock>) -> Self {
        Self {
            store: Arc::new(McpAppStore::with_clock(user_data, Arc::clone(&clock))),
            approvals: Mutex::new(McpAppApprovalQueue::new()),
            bot_capture_seq: std::sync::atomic::AtomicU64::new(0),
            clock,
        }
    }

    /// Underlying durable per-chat store.
    pub fn store(&self) -> &Arc<McpAppStore> {
        &self.store
    }

    /// Lightweight index of apps stored for `chat_id`.
    pub fn index(&self, chat_id: &str) -> Result<Vec<McpAppIndexEntryV1>, String> {
        self.store.index(chat_id)
    }

    /// Present a captured MCP App from a finished chat tool call (`details["mcpAppCapture"]`).
    pub async fn present_from_details(
        &self,
        chat_id: &str,
        generation_id: &str,
        tool_call_id: &str,
        details: Option<&Value>,
        unattended: bool,
    ) -> Option<McpAppViewV1> {
        let token = mcp_app_capture_token(details)?;
        let capture = take_mcp_app_call(&token)?;
        self.present_capture(chat_id, generation_id, tool_call_id, capture, unattended).await
    }

    /// Present a captured MCP App for a Bot conversation (`bot:<botId>`).
    pub async fn present_for_bot(
        &self,
        bot_id: &str,
        tool_call_id: &str,
        details: Option<&Value>,
        attended: bool,
    ) -> Option<McpAppViewV1> {
        if tool_call_id.is_empty() {
            return None;
        }
        let token = mcp_app_capture_token(details)?;
        let capture = take_mcp_app_call(&token)?;
        let seq = self.bot_capture_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let now_ms = self.clock.now_ms().max(0) as u64;
        self.present_capture(
            &mcp_app_bot_chat_id(bot_id),
            &mcp_app_bot_generation_id(now_ms, seq),
            tool_call_id,
            capture,
            !attended,
        )
        .await
    }

    /// Read (when attended), validate, and persist one captured app. Never panics.
    pub async fn present_capture(
        &self,
        chat_id: &str,
        generation_id: &str,
        tool_call_id: &str,
        capture: McpAppCallCapture,
        unattended: bool,
    ) -> Option<McpAppViewV1> {
        let (tool_input, tool_result) = bounded_tool_data(&capture);
        if unattended {
            return self
                .store
                .add(
                    chat_id,
                    McpAppAddInput {
                        generation_id: generation_id.to_owned(),
                        tool_call_id: tool_call_id.to_owned(),
                        server_id: capture.server_id,
                        server_name: capture.server_name,
                        resource_uri: capture.resource_uri,
                        tool: capture.tool,
                        tool_input,
                        tool_result,
                        csp: McpAppCsp::default(),
                        prefers_border: None,
                        html: None,
                        unattended: true,
                    },
                )
                .ok();
        }
        let raw_resource = (capture.read_resource)().await.ok()?;
        let parsed = parse_mcp_app_resource(&raw_resource, &capture.resource_uri).ok()?;
        self.store
            .add(
                chat_id,
                McpAppAddInput {
                    generation_id: generation_id.to_owned(),
                    tool_call_id: tool_call_id.to_owned(),
                    server_id: capture.server_id,
                    server_name: capture.server_name,
                    resource_uri: capture.resource_uri,
                    tool: capture.tool,
                    tool_input,
                    tool_result,
                    csp: parsed.csp,
                    prefers_border: parsed.prefers_border,
                    html: Some(parsed.html),
                    unattended: false,
                },
            )
            .ok()
    }

    /// Open a stored app (`mcpApps:open`), fetching and resolving its document via `fetch_resource`
    /// if it was deferred during an unattended turn.
    pub async fn open_app<F, Fut>(&self, chat_id: &str, app_id: &str, fetch_resource: F) -> Result<OpenedMcpApp, String>
    where
        F: FnOnce(&str, &str) -> Fut,
        Fut: std::future::Future<Output = Result<Value, String>>,
    {
        let stored = self.store.get(chat_id, app_id)?;
        let (record, html) = match stored.html {
            Some(html) => (stored.record, html),
            None => {
                let raw = fetch_resource(&stored.record.server_id, &stored.record.resource_uri).await?;
                let parsed = parse_mcp_app_resource(&raw, &stored.record.resource_uri)?;
                let resolved = self.store.resolve_document(
                    chat_id,
                    app_id,
                    ResolvedMcpAppDocument {
                        html: parsed.html,
                        csp: parsed.csp,
                        prefers_border: parsed.prefers_border,
                    },
                )?;
                let html = resolved.html.ok_or_else(|| "The app's document could not be loaded.".to_owned())?;
                (resolved.record, html)
            }
        };
        let src = register_mcp_app_document(html.clone(), record.csp.clone());
        Ok(OpenedMcpApp { src, view: record.to_view(), html })
    }

    /// Evaluate policy and either run, ask via approval card, or refuse an app's `tools/call`.
    pub async fn evaluate_and_run_tool<F, Fut>(
        &self,
        chat_id: &str,
        app_id: &str,
        server_name: &str,
        tool: &LiveAppServerTool,
        arguments: Map<String, Value>,
        facts: &McpAppToolFacts,
        confirmed: bool,
        execute: F,
    ) -> Result<McpAppToolCallOutcome, String>
    where
        F: FnOnce(Map<String, Value>) -> Fut,
        Fut: std::future::Future<Output = Result<Map<String, Value>, String>>,
    {
        if !mcp_app_tool_callable_by_app(tool.meta.as_ref()) {
            return Err("That tool is not available to apps.".to_owned());
        }
        if tool.hidden {
            return Err("That tool is turned off in Aiden.".to_owned());
        }
        if !fits_mcp_app_data(&Value::Object(arguments.clone()), limits::TOOL_DATA_BYTES) {
            return Err("The tool call's arguments are too large.".to_owned());
        }
        let aiden_args = serde_json::to_string(&Value::Object(arguments.clone()))
            .ok()
            .and_then(|s| aiden_json::parse(&s).ok())
            .unwrap_or_else(|| aiden_json::Value::Object(aiden_json::Object::new()));
        let verdict = mcp_app_tool_verdict(&McpAppToolVerdictInput {
            agent_tool_name: &tool.agent_tool_name,
            remote_name: &tool.name,
            annotations: tool.annotations.as_ref(),
            args: &aiden_args,
            facts,
        });
        match verdict {
            McpAppToolVerdict::Block { reason } => Ok(McpAppToolCallOutcome::Refused { notice: reason }),
            McpAppToolVerdict::Ask if !confirmed => {
                let now_ms = self.clock.now_ms().max(0) as u64;
                let approval = self.approvals.lock().unwrap_or_else(std::sync::PoisonError::into_inner).stage(
                    chat_id,
                    app_id,
                    server_name,
                    tool.info(),
                    arguments,
                    now_ms,
                )?;
                Ok(McpAppToolCallOutcome::Approval { approval })
            }
            McpAppToolVerdict::Run | McpAppToolVerdict::Ask => {
                let result = execute(arguments).await?;
                if !fits_mcp_app_data(&Value::Object(result.clone()), 1024 * 1024) {
                    return Err("The server's answer is too large to hand to the app.".to_owned());
                }
                Ok(McpAppToolCallOutcome::Result { result })
            }
        }
    }

    /// Claim a waiting approval when the user presses Run; caller then re-fetches live facts and
    /// calls [`Self::evaluate_and_run_tool`] with `confirmed = true` so a newly added Block rule
    /// still refuses the call.
    pub fn take_approval(
        &self,
        chat_id: &str,
        app_id: &str,
        approval_id: &str,
    ) -> Result<aiden_extensions::mcp_apps_policy::WaitingMcpAppCall, String> {
        let now_ms = self.clock.now_ms().max(0) as u64;
        self.approvals.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take(
            chat_id,
            app_id,
            approval_id,
            now_ms,
        )
    }

    /// Forget a pending approval when the user presses Deny or the frame unmounts.
    pub fn dismiss_approval(&self, chat_id: &str, app_id: &str, approval_id: &str) {
        self.approvals.lock().unwrap_or_else(std::sync::PoisonError::into_inner).dismiss(chat_id, app_id, approval_id);
    }

    /// Persist a normalized `ui/update-model-context` update for `(chat_id, app_id)`.
    pub fn update_model_context(&self, chat_id: &str, app_id: &str, params: &Map<String, Value>) -> Result<(), String> {
        let update = normalize_mcp_app_model_context(params).ok_or_else(|| {
            format!(
                "Model context must be text or structured content within {} KiB.",
                limits::MODEL_CONTEXT_BYTES / 1024
            )
        })?;
        match update {
            ModelContextUpdate::Set(text) => self.store.set_model_context(chat_id, app_id, Some(&text)),
            ModelContextUpdate::Clear => self.store.set_model_context(chat_id, app_id, None),
        }
    }

    /// Build the `<mcp_app_context>` turn note for the next turn of `chat_id` (only from servers
    /// still admitted for this chat).
    pub fn take_turn_note<F>(&self, chat_id: &str, admitted: F) -> Option<String>
    where
        F: Fn(&str) -> bool,
    {
        let updates: Vec<TurnNoteAppContext> = self
            .store
            .take_model_context_updates(chat_id, admitted)
            .into_iter()
            .map(|u| TurnNoteAppContext { server_name: u.server_name, title: u.title, text: u.text })
            .collect();
        mcp_apps_turn_note(&updates)
    }

    /// Save validated download files into `dest_dir` and mark each saved file with macOS
    /// `com.apple.quarantine`.
    pub fn save_download_files(dest_dir: &Path, files: &[McpAppDownloadFile]) -> Result<Vec<PathBuf>, String> {
        std::fs::create_dir_all(dest_dir).map_err(|e| format!("Could not prepare download folder: {e}"))?;
        let mut written = Vec::with_capacity(files.len());
        for file in files {
            let target = unique_dest_path(dest_dir, &file.name);
            std::fs::write(&target, &file.bytes).map_err(|e| format!("Could not save {}: {e}", file.name))?;
            let _ = quarantine_downloaded_file(&target);
            written.push(target);
        }
        Ok(written)
    }

    /// Delete `chat_id`'s stored apps and refuse late writes for it.
    pub fn delete_chat(&self, chat_id: &str) {
        self.store.delete_chat(chat_id);
    }

    /// Startup sweep removing app files whose chats/Bots no longer exist.
    pub fn sweep_orphans<F>(&self, chat_exists: F) -> usize
    where
        F: Fn(&str) -> bool,
    {
        self.store.sweep(chat_exists)
    }

    /// Create the per-turn `aiden.mcp-apps` runtime extension (`main/services/mcp-apps-core.ts`)
    /// that injects pending `<mcp_app_context>` notes and captures finished MCP App tool calls in
    /// the background (15s read deadline, never blocking the reply).
    pub fn create_turn_extension(
        self: &Arc<Self>,
        chat_id: impl Into<String>,
        generation_id: impl Into<String>,
        admitted_servers: std::collections::HashSet<String>,
        unattended: bool,
        on_presented: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<dyn aiden_agent_runtime::RuntimeExtension> {
        let chat_id = chat_id.into();
        let turn_note = self.take_turn_note(&chat_id, |srv| admitted_servers.contains(srv));
        Arc::new(McpAppsTurnExtension {
            service: Arc::clone(self),
            chat_id,
            generation_id: generation_id.into(),
            turn_note,
            unattended,
            on_presented,
        })
    }
}

/// Per-turn `aiden.mcp-apps` [`aiden_agent_runtime::RuntimeExtension`].
struct McpAppsTurnExtension {
    service: Arc<McpAppsService>,
    chat_id: String,
    generation_id: String,
    turn_note: Option<String>,
    unattended: bool,
    on_presented: Arc<dyn Fn() + Send + Sync>,
}

#[async_trait::async_trait]
impl aiden_agent_runtime::RuntimeExtension for McpAppsTurnExtension {
    fn id(&self) -> &str {
        "aiden.mcp-apps"
    }

    fn volatile_system_prompt(&self) -> Option<String> {
        self.turn_note.clone()
    }

    async fn after_tool_call(
        &self,
        call: aiden_agent_core::AfterToolCallContext<'_>,
    ) -> Result<Option<aiden_agent_core::AfterToolCallResult>, aiden_agent_core::AgentError> {
        if call.is_error {
            return Ok(None);
        }
        let Some(token) = call
            .result
            .details
            .as_ref()
            .and_then(|d| d.get("mcpAppCapture"))
            .and_then(aiden_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let Some(capture) = take_mcp_app_call(&token) else {
            return Ok(None);
        };
        let service = Arc::clone(&self.service);
        let chat_id = self.chat_id.clone();
        let generation_id = self.generation_id.clone();
        let tool_call_id = call.tool_call.id.clone();
        let unattended = self.unattended;
        let on_presented = Arc::clone(&self.on_presented);
        tokio::spawn(async move {
            let fut = service.present_capture(&chat_id, &generation_id, &tool_call_id, capture, unattended);
            if let Ok(Some(_)) = tokio::time::timeout(std::time::Duration::from_secs(15), fut).await {
                (on_presented)();
            }
        });
        Ok(None)
    }
}

fn bounded_tool_data(capture: &McpAppCallCapture) -> (Map<String, Value>, Map<String, Value>) {
    let input = if fits_mcp_app_data(&Value::Object(capture.args.clone()), limits::TOOL_DATA_BYTES) {
        capture.args.clone()
    } else {
        Map::new()
    };
    let normalized = normalize_mcp_app_tool_result(&capture.result);
    let result = if fits_mcp_app_data(&Value::Object(normalized.clone()), limits::TOOL_DATA_BYTES) {
        normalized
    } else {
        let mut fallback = Map::new();
        fallback.insert(
            "content".to_owned(),
            serde_json::json!([{ "type": "text", "text": "The tool's result was too large to hand to this app." }]),
        );
        if normalized.get("isError").and_then(Value::as_bool) == Some(true) {
            fallback.insert("isError".to_owned(), Value::Bool(true));
        }
        fallback
    };
    (input, result)
}

fn unique_dest_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (name, None),
    };
    for n in 1..=999 {
        let next_name = match ext {
            Some(e) => format!("{stem}-{n}.{e}"),
            None => format!("{stem}-{n}"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{name}-{}", uuid::Uuid::new_v4()))
}
