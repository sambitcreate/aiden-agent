//! The desktop `BrowserToolPort` (`llm-client.ts` `port: { getState, command }`): the agent's
//! browser tools reach the Environment browser through [`BrowserService`], bound to one workspace
//! and chat. The CEF sidecar starts only when a command needs a page (an explicit tool call).

use std::sync::Arc;

use aiden_browser::chat_presentation::resolve_browser_show_chat_id;
use aiden_browser::core_helpers::{
    BROWSER_ACTION_INTERRUPTED, BrowserActionCheck, BrowserActionSource, browser_abort, browser_deadline,
    browser_redact_preview_urls, browser_result, browser_url, redact_browser_data,
};
use aiden_browser::engine::{BrowserService, UserAction};
use aiden_browser::files::BrowserFileService;
use aiden_browser::page_actions::{self, PageActionChecks};
use aiden_browser::tools::{BrowserAbortSignal, BrowserToolCommandResult, BrowserToolPort};
use aiden_browser::types::BrowserCommandResult;
use aiden_browser::types::{BrowserAppearance, BrowserState, BrowserViewport, chat_browser_state};
use async_trait::async_trait;
use serde_json::Value;

use crate::app_proposals::pins::{Pinned, Pins};

/// [`BrowserToolPort`] over the app's [`BrowserService`].
pub struct DesktopBrowserToolPort {
    service: Arc<BrowserService>,
    files: Option<Arc<BrowserFileService>>,
    workspace_id: String,
    chat_id: String,
    credential_boundary: bool,
    source: BrowserActionSource,
    approvals: Arc<BrowserApprovals>,
}

impl DesktopBrowserToolPort {
    /// A port bound to `workspace_id` and `chat_id`.
    pub fn new(
        service: Arc<BrowserService>,
        files: Option<Arc<BrowserFileService>>,
        workspace_id: String,
        chat_id: String,
    ) -> Self {
        Self {
            service,
            files,
            workspace_id,
            chat_id,
            credential_boundary: false,
            source: BrowserActionSource::Agent,
            approvals: Arc::default(),
        }
    }

    /// The port of the turn its chat now runs: what the person allows on this chat's cards is held
    /// here, for as long as the turn's tools live, in place of the turn before it.
    pub fn for_running_turn(self) -> Self {
        let mut turns = BROWSER_TURNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        turns.retain(|_, approvals| approvals.strong_count() > 0);
        turns.insert((service_key(&self.service), self.chat_id.clone()), Arc::downgrade(&self.approvals));
        drop(turns);
        self
    }

    /// `credentialBoundary: true`: the port a Bot's own agent drives its browser through.
    /// Snapshots are masked, secret fields refuse typing, and boundary-refused actions fail.
    pub fn with_credential_boundary(mut self) -> Self {
        self.credential_boundary = true;
        self
    }

    /// The person's own commands (`source: "user"`): never refused for a tab they hold.
    pub fn for_person(mut self) -> Self {
        self.source = BrowserActionSource::User;
        self
    }

    /// `browserService.getState(workspace.id, params.chatId)`: only this chat's own tabs and the
    /// workspace's unowned ones, with the active tab re-picked from them (`chatBrowserState`), so
    /// another chat's tab can't be listed, defaulted to or read.
    fn state(&self) -> BrowserState {
        chat_browser_state(&self.service.get_state(&self.workspace_id), Some(&self.chat_id))
    }

    fn result(&self, state: BrowserState, tab_id: Option<String>) -> BrowserToolCommandResult {
        BrowserToolCommandResult { tab_id, ..BrowserToolCommandResult::state(state) }
    }
}

fn str_of<'a>(command: &'a Value, key: &str) -> Option<&'a str> {
    command.get(key).and_then(Value::as_str)
}

/// Agent commands (`ACTIONS_AGENT`); anything else is the person's only.
const ACTIONS_AGENT: [&str; 16] = [
    "create",
    "open_file",
    "select",
    "close",
    "navigate",
    "viewport",
    "appearance",
    "snapshot",
    "click",
    "type",
    "press",
    "scroll",
    "evaluate",
    "wait",
    "record_start",
    "record_stop",
];

/// The default `timeoutMs` a navigation or a file preview's first load waits for.
const BROWSER_LOAD_TIMEOUT_MS: u64 = 15_000;

impl DesktopBrowserToolPort {
    /// `assertBrowserToolApproval`, asked right before an approved call's effect: the page must still be
    /// the one approved (same tab, URL, document revision, no person took control) and the call
    /// must act on the approved tab. Calls that were never asked about pass.
    fn action_approval(&self, call_id: &str, command_tab: Option<&str>) -> BrowserActionCheck {
        let Some((approval, args)) = self.approvals.action.get(call_id) else { return Arc::new(|| Ok(())) };
        let command_tab = command_tab.map(str::to_owned);
        let (service, chat_id) = (Arc::clone(&self.service), self.chat_id.clone());
        Arc::new(move || {
            let expired = |reason: &str| {
                aiden_browser::policies::BrowserApprovalExpiredError { reason: reason.to_owned() }.to_string()
            };
            if command_tab.as_ref().is_some_and(|tab| *tab != approval.target.tab_id) {
                return Err(expired("tab changed"));
            }
            let current = service
                .approval_target(&approval.target.workspace_id, Some(&approval.target.tab_id), Some(&chat_id))
                .map_err(|_| expired("invalid target"))?;
            aiden_browser::policies::assert_browser_tool_approval(&approval, &approval.tool_name, &args, &current)
                .map_err(|e| e.to_string())
        })
    }

    /// `{ type: "show", presentationChatId: resolveBrowserShowChatId(chat, tab owner) }`.
    fn emit_show(&self, tab_id: &str) {
        let owner = self.state().tabs.into_iter().find(|t| t.id == tab_id).and_then(|t| t.presentation_chat_id);
        let show_chat = resolve_browser_show_chat_id(Some(self.chat_id.as_str()), owner.as_deref()).map(str::to_owned);
        self.service.emit_show(&self.workspace_id, tab_id, show_chat);
    }

    fn redact(&self, text: &str) -> String {
        self.files.as_ref().map_or_else(|| text.to_owned(), |files| files.redact_text(text))
    }

    /// `redactBrowserData(result)`: no preview capability token leaves the service in a result.
    fn redact_result(&self, result: BrowserToolCommandResult) -> Result<BrowserToolCommandResult, String> {
        let Some(files) = &self.files else { return Ok(result) };
        let redact = |text: &str| files.redact_text(text);
        let json = |value: Value| redact_browser_data(&value, &redact);
        let to = |e: serde_json::Error| e.to_string();
        let state = serde_json::from_value(json(serde_json::to_value(&result.state).map_err(to)?)).map_err(to)?;
        let snapshot = match result.snapshot {
            Some(snapshot) => {
                // Paths are relative to the result object: `snapshot.image.data` stays as is.
                let wrapped = json(serde_json::json!({ "snapshot": snapshot }));
                Some(serde_json::from_value(wrapped["snapshot"].clone()).map_err(to)?)
            }
            None => None,
        };
        let recording = match result.recording {
            Some(recording) => {
                Some(serde_json::from_value(json(serde_json::to_value(recording).map_err(to)?)).map_err(to)?)
            }
            None => None,
        };
        Ok(BrowserToolCommandResult {
            state,
            tab_id: result.tab_id.map(|id| files.redact_text(&id)),
            value: result.value.map(json),
            snapshot,
            recording,
        })
    }

    /// `tab.queue.run(...)` for an agent page action: waits its turn behind earlier actions on the
    /// tab, then runs `op` (a blocking engine call) off the async thread. A person's input, a
    /// closed tab or the call's abort settles the action at once with the TS error.
    async fn queued<T: Send + 'static>(
        &self,
        tab_id: &str,
        signal: &BrowserAbortSignal,
        allowed: &BrowserActionCheck,
        op: impl FnOnce(PageActionChecks) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let queue = self.service.action_queue(tab_id);
        let (service, lease_tab) = (Arc::clone(&self.service), tab_id.to_owned());
        queue
            .run(self.source, Some(signal.clone()), |check, interrupted| async move {
                check()?;
                // "Playwright actionability waits use animation frames, including user initiated
                // automation. Acquire only after the action leaves the queue."
                let _lease = service.acquire_background_lease(&lease_tab, Some(signal));
                let (tx, rx) = tokio::sync::oneshot::channel();
                let checks = PageActionChecks::with_before_effect(Arc::clone(&check), Arc::clone(allowed));
                std::thread::spawn(move || {
                    let awake = service.wake_tab(&lease_tab, true).map_err(|e| e.to_string());
                    // The page may have moved while the action waited for its turn.
                    drop(tx.send(awake.and_then(|()| checks.before_effect()).and_then(|()| op(checks))));
                });
                let mut rx = rx;
                let work = async { (&mut rx).await.map_err(|_| "Browser action failed.".to_owned())? };
                let work = async {
                    tokio::select! {
                        res = work => res,
                        () = signal.aborted() => Err(browser_abort(Some(signal)).err().unwrap_or_else(|| "Browser action cancelled.".to_owned())),
                    }
                };
                let (outcome, settled) = tokio::select! {
                    res = work => (res, true),
                    () = interrupted.cancelled() => (Err(BROWSER_ACTION_INTERRUPTED.to_owned()), false),
                };
                // NOTE O-browser12: TS awaits the operation itself, whose interrupted dispatch
                // still runs its `finally` cleanup (the up event, the agent cursor) before the
                // command rejects. Give an interrupted action a moment to settle the same way.
                if !settled {
                    drop(tokio::time::timeout(std::time::Duration::from_millis(1_000), &mut rx).await);
                }
                outcome
            })
            .await
    }

    /// The agent's `open_file` once admitted (TS `case "open_file"` with `context.source ===
    /// "agent"`): acquire the preview's lease, open or navigate the tab, and hand the lease to the
    /// tab. `signal` is the call's signal joined with the workspace's acquisition controller, so
    /// revoked agent access or a closed workspace stops it at every step, and a tab it already
    /// created closes again (`catch { if (created) this.close(created) }`).
    #[allow(clippy::too_many_arguments)]
    async fn open_agent_file(
        &self,
        files: &Arc<BrowserFileService>,
        ws: &str,
        chat: &str,
        path: &str,
        prepared: Option<&aiden_browser::files::PreparedBrowserFile>,
        assets: Option<&[String]>,
        command: &Value,
        existing: Option<String>,
        timeout_ms: Option<u64>,
        readiness_none: bool,
        signal: &BrowserAbortSignal,
    ) -> Result<BrowserCommandResult, String> {
        let err = |e: aiden_browser::engine::BrowserEngineError| e.to_string();
        let reservation = files.open(ws, path, prepared, assets, Some(signal)).await?;
        if let Err(error) = browser_abort(Some(signal)) {
            reservation.release();
            return Err(error);
        }
        let url = reservation.url.clone();
        let show = command.get("show").and_then(Value::as_bool).unwrap_or(true);
        let deadline = timeout_ms.unwrap_or(BROWSER_LOAD_TIMEOUT_MS);
        let service = Arc::clone(&self.service);
        let creating = existing.is_none();
        let (ws2, chat2, url2) = (ws.to_owned(), chat.to_owned(), url.clone());
        let load = async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                drop(
                    tx.send(match &existing {
                        Some(id) => service.navigate_tab(&ws2, id, &url2).map_err(err),
                        None => service
                            .create_tab(UserAction::explicit(), &ws2, Some(&url2), None, Some(&chat2), show)
                            .map_err(err),
                    }),
                );
            });
            rx.await.map_err(|_| "Browser action failed.".to_owned())?
        };
        let res = if readiness_none { load.await } else { browser_deadline(load, deadline, Some(signal)).await };
        let res = res.and_then(|res| match browser_abort(Some(signal)) {
            Ok(()) => Ok(res),
            Err(error) => {
                if creating && let Some(id) = &res.tab_id {
                    drop(self.service.close_tab(ws, id));
                }
                Err(error)
            }
        });
        if let Ok(BrowserCommandResult { tab_id: Some(id), .. }) = &res {
            // The preview's lease follows the tab until it navigates away or closes.
            files.commit_consumer(ws, id, &url);
        }
        // `finally { reservation?.release() }`: the tab's lease now keeps the origin.
        reservation.release();
        res
    }

    fn redacted(&self, outcome: Result<BrowserToolCommandResult, String>) -> Result<BrowserToolCommandResult, String> {
        match outcome {
            Ok(result) => self.redact_result(result),
            Err(message) => Err(self.redact(&message)),
        }
    }

    async fn run_command(
        &self,
        command: Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
        before_effect: Option<BrowserActionCheck>,
    ) -> Result<BrowserToolCommandResult, String> {
        browser_abort(Some(signal))?;
        let action = str_of(&command, "action").ok_or("Invalid browser command.")?.to_owned();
        if self.source == BrowserActionSource::Agent && !self.state().agent_access_allowed {
            return Err("Agent browser access is disabled in Browser settings.".to_owned());
        }
        if self.source == BrowserActionSource::Agent && !ACTIONS_AGENT.contains(&action.as_str()) {
            return Err("This browser command is available only to the user.".to_owned());
        }
        if self.credential_boundary
            || aiden_browser::bot_workspaces::bot_id_for_browser_workspace(&self.workspace_id).is_some()
        {
            self.service.check_bot_command(&self.workspace_id, &command, self.source, self.credential_boundary)?;
        }
        // `beforeEffect`: an approved page action runs only on the page the person approved.
        let approval = self.action_approval(call_id, str_of(&command, "tabId"));
        let allowed: BrowserActionCheck = match before_effect {
            Some(before_effect) => Arc::new(move || before_effect().and_then(|()| approval())),
            None => approval,
        };
        allowed()?;
        let ws = self.workspace_id.clone();
        let chat = self.chat_id.clone();
        let tab_id = str_of(&command, "tabId").map(str::to_owned);
        let tab = || tab_id.clone().ok_or_else(|| "A browser tab is required.".to_owned());
        let err = |e: aiden_browser::engine::BrowserEngineError| e.to_string();
        let timeout_ms = command.get("timeoutMs").and_then(Value::as_u64);
        let readiness_none = str_of(&command, "readiness") == Some("none");
        match action.as_str() {
            "create" | "open_link" => {
                let show = command.get("show").and_then(Value::as_bool).unwrap_or(true);
                let res = self
                    .service
                    .create_tab(UserAction::explicit(), &ws, str_of(&command, "url"), None, Some(&chat), show)
                    .map_err(err)?;
                if show && let Some(id) = &res.tab_id {
                    self.emit_show(id);
                }
                Ok(self.result(res.state, res.tab_id))
            }
            "select" => {
                let id = tab()?;
                let res = self.service.select_tab(&ws, &id, Some(&chat)).map_err(err)?;
                // `select` emits `show` for agents (never for a floating page).
                self.emit_show(&id);
                Ok(self.result(res.state, res.tab_id))
            }
            "close" => {
                let res = self.service.close_tab(&ws, &tab()?).map_err(err)?;
                Ok(self.result(res.state, res.tab_id))
            }
            "navigate" => {
                let id = tab()?;
                let url = browser_url(str_of(&command, "url").ok_or("A browser URL is required.")?)?;
                // NOTE O-browser14: the service's queued `navigate` command, which stops its own
                // timed-out load and leaves a newer navigation alone.
                let readiness = if readiness_none {
                    aiden_browser::engine::NavigateReadiness::None
                } else {
                    aiden_browser::engine::NavigateReadiness::Load
                };
                let res = self
                    .service
                    .navigate_command(
                        &ws,
                        &id,
                        &url,
                        aiden_browser::engine::NavigateOptions {
                            source: self.source,
                            readiness,
                            timeout_ms: Some(timeout_ms.unwrap_or(BROWSER_LOAD_TIMEOUT_MS)),
                            signal: Some(signal.clone()),
                            before_effect: Some(Arc::clone(&allowed)),
                        },
                    )
                    .await?;
                Ok(self.result(res.state, res.tab_id))
            }
            "open_file" => {
                let files = self.files.as_ref().ok_or("Local previews are unavailable.")?;
                let path = str_of(&command, "path").ok_or("A local document path is required.")?;
                let assets: Option<Vec<String>> = command
                    .get("assetPaths")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                // `preparedFile` (llm-client.ts `browserFileApprovals`): the exact grant prepared
                // when the call was reviewed, approved now if the person had to allow it.
                let prepared = match self.approvals.file.take(call_id) {
                    Pinned::Work(prepared) => Some(prepared),
                    Pinned::NotAsked | Pinned::Spent => None,
                };
                if let Some(prepared) = prepared.as_ref().filter(|p| p.requires_approval) {
                    files.approve(prepared)?;
                }
                // NOTE O-browser13: `agentFileAcquisitions`: turning agent access off or closing the
                // workspace aborts this acquisition (`AbortSignal.any([controller.signal, signal])`).
                let (acquisition_id, revoked) = self.service.begin_agent_file_acquisition(&ws);
                let acquisition = revoked.any(signal);
                let opened = self
                    .open_agent_file(
                        files,
                        &ws,
                        &chat,
                        path,
                        prepared.as_ref(),
                        assets.as_deref(),
                        &command,
                        tab_id.clone(),
                        timeout_ms,
                        readiness_none,
                        &acquisition,
                    )
                    .await;
                self.service.end_agent_file_acquisition(&ws, acquisition_id);
                let res = opened?;
                Ok(self.result(res.state, res.tab_id))
            }
            "viewport" => {
                let id = tab()?;
                let viewport: BrowserViewport =
                    serde_json::from_value(command.get("viewport").cloned().unwrap_or_default())
                        .map_err(|e| e.to_string())?;
                let service = Arc::clone(&self.service);
                let (ws2, id2) = (ws.clone(), id.clone());
                let state =
                    self.queued(&id, signal, &allowed, move |_| service.try_set_viewport(&ws2, &id2, viewport)).await?;
                Ok(self.result(state, Some(id)))
            }
            "appearance" => {
                let id = tab()?;
                let appearance: BrowserAppearance =
                    serde_json::from_value(command.get("appearance").cloned().unwrap_or_default())
                        .map_err(|_| "Invalid browser appearance.".to_owned())?;
                let service = Arc::clone(&self.service);
                let (ws2, id2) = (ws.clone(), id.clone());
                let res = self
                    .queued(&id, signal, &allowed, move |_| service.set_appearance(&ws2, &id2, appearance).map_err(err))
                    .await?;
                Ok(self.result(res.state, res.tab_id))
            }
            "snapshot" => {
                let id = tab()?;
                let include_image = command.get("includeImage").and_then(Value::as_bool).unwrap_or(false);
                let service = Arc::clone(&self.service);
                let (ws2, id2) = (ws.clone(), id.clone());
                let boundary = self.credential_boundary;
                let snapshot = self
                    .queued(&id, signal, &allowed, move |_| {
                        if boundary {
                            service.snapshot_bot_tab(&ws2, &id2, include_image).map_err(err)
                        } else {
                            service.snapshot_tab(&ws2, &id2, include_image).map_err(err)
                        }
                    })
                    .await?;
                // `browserRedactPreviewUrls(snapshot)`: nested accessibility and diagnostic URLs
                // never carry a preview capability.
                let snapshot = serde_json::from_value(browser_redact_preview_urls(
                    &serde_json::to_value(&snapshot).map_err(|e| e.to_string())?,
                ))
                .map_err(|e: serde_json::Error| e.to_string())?;
                Ok(BrowserToolCommandResult { snapshot: Some(snapshot), ..self.result(self.state(), Some(id)) })
            }
            "click" | "type" | "press" | "scroll" | "evaluate" | "wait" => {
                let id = tab()?;
                let mut params = command.clone();
                if let Some(obj) = params.as_object_mut() {
                    obj.remove("action");
                    obj.remove("tabId");
                }
                let service = Arc::clone(&self.service);
                let boundary = self.credential_boundary;
                let agent = self.source == BrowserActionSource::Agent;
                let (ws2, id2, action2) = (ws.clone(), id.clone(), action.clone());
                // NOTE O-browser12: `press` is a trusted keyDown/keyUp pair like TS `press`, and an
                // agent action shows (and always removes) the agent cursor.
                let value = self
                    .queued(&id, signal, &allowed, move |checks| {
                        if boundary {
                            return service.run_bot_page_action(&ws2, &id2, &action2, params, checks, agent);
                        }
                        page_actions::run_page_action(&service.engine(), &id2, &action2, params, &checks, agent)
                    })
                    .await?;
                // `result.value = browserResult(...)`: an evaluate result over 256 KB fails the call.
                let value =
                    if action == "evaluate" { Some(browser_result(value.get("value").cloned())?) } else { None };
                Ok(BrowserToolCommandResult { value, ..self.result(self.state(), Some(id)) })
            }
            "record_start" | "record_stop" => {
                let id = tab()?;
                let start = action == "record_start";
                let service = Arc::clone(&self.service);
                let (ws2, id2) = (ws.clone(), id.clone());
                // NOTE O-browser13: `startRecording(tab, input.fps ?? defaults.recordingFps)`.
                let fps = command.get("fps").and_then(Value::as_f64).map(|fps| fps.round().clamp(1.0, 60.0) as u32);
                // NOTE Gate-rest2: `startRecording(tab, fps, signal)`: a cancelled start rejects.
                let start_signal = signal.clone();
                let (res, recording) = self
                    .queued(&id, signal, &allowed, move |_| {
                        service.set_recording_with_signal(&ws2, &id2, start, fps, Some(&start_signal)).map_err(err)
                    })
                    .await?;
                Ok(BrowserToolCommandResult { recording, ..self.result(res.state, res.tab_id) })
            }
            _ => Err("This browser command is available only to the user.".to_owned()),
        }
    }
}

#[async_trait]
impl BrowserToolPort for DesktopBrowserToolPort {
    async fn get_state(&self) -> Result<BrowserState, String> {
        Ok(self.state())
    }

    /// `command()`: `runCommand`, with every error message and the result redacted of preview
    /// capability tokens (`browserFileService.redactText`, `redactBrowserData`).
    async fn command(
        &self,
        command: Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
    ) -> Result<BrowserToolCommandResult, String> {
        self.redacted(self.run_command(command, signal, call_id, None).await)
    }

    async fn allowed_command(
        &self,
        command: Value,
        signal: &BrowserAbortSignal,
        call_id: &str,
        before_effect: BrowserActionCheck,
    ) -> Result<BrowserToolCommandResult, String> {
        self.redacted(self.run_command(command, signal, call_id, Some(before_effect)).await)
    }
}

/// Registered browser services by chat-workspace map address.
type ApprovalBrowsers = Vec<(usize, std::sync::Weak<BrowserService>)>;

type ChatWorkspaces = std::sync::Mutex<std::collections::HashMap<String, (String, std::path::PathBuf)>>;

/// Each app's browser service by its chat-workspace map, for approval admission (which sees only
/// the config stores and that map). Keyed per app so several apps in one process (the e2e
/// harness) never read each other's tabs.
static APPROVAL_BROWSERS: std::sync::LazyLock<std::sync::Mutex<ApprovalBrowsers>> =
    std::sync::LazyLock::new(Default::default);

fn workspaces_key(workspaces: &ChatWorkspaces) -> usize {
    std::ptr::from_ref(workspaces) as usize
}

/// Register the app's browser service for its chat-workspace map ([`approval_target_url`],
/// [`prepare_browser_action_approval`]).
pub fn register_approval_browser(workspaces: &Arc<ChatWorkspaces>, service: &Arc<BrowserService>) {
    let key = workspaces_key(workspaces);
    let mut browsers = APPROVAL_BROWSERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    browsers.retain(|(other, weak)| *other != key && weak.strong_count() > 0);
    browsers.push((key, Arc::downgrade(service)));
}

fn approval_browser(workspaces: &ChatWorkspaces) -> Option<Arc<BrowserService>> {
    let key = workspaces_key(workspaces);
    APPROVAL_BROWSERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(other, _)| *other == key)
        .and_then(|(_, weak)| weak.upgrade())
}

fn service_key(service: &BrowserService) -> usize {
    std::ptr::from_ref(service) as usize
}

/// What the cards of one turn's browser calls allowed (`browserActionApprovals` and
/// `browserFileApprovals`, which main keeps per generation): some providers use the same call ids
/// in every chat and reply.
#[derive(Default)]
struct BrowserApprovals {
    /// The pinned page, and the arguments the person saw.
    action: Pins<(aiden_browser::policies::BrowserToolApproval, Value)>,
    /// The exact document and assets.
    file: Pins<aiden_browser::files::PreparedBrowserFile>,
}

/// A browser service's address and a chat.
type BrowserTurnKey = (usize, String);

/// Each chat's running turn, for as long as its browser tools live.
static BROWSER_TURNS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<BrowserTurnKey, std::sync::Weak<BrowserApprovals>>>,
> = std::sync::LazyLock::new(Default::default);

fn running_turn(service: &BrowserService, chat_id: &str) -> Option<Arc<BrowserApprovals>> {
    let turns = BROWSER_TURNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    turns.get(&(service_key(service), chat_id.to_owned()))?.upgrade()
}

/// A call of `chat_id`'s turn is about to be reviewed: what an earlier call with the same id was
/// allowed to do is no longer approved.
pub fn start_browser_review(workspaces: &ChatWorkspaces, chat_id: &str, call_id: &str) {
    if let Some(turn) = approval_browser(workspaces).and_then(|service| running_turn(&service, chat_id)) {
        turn.action.forget(call_id);
        turn.file.forget(call_id);
    }
}

/// `prepareBrowserToolApproval` at Ask time: pins the action's page (the explicit tab, else the
/// chat workspace's active tab) so a reload, navigation or a person's input before Allow refuses
/// it. Returns the card summary (the action + the page URL), or the reason to block the call.
pub fn prepare_browser_action_approval(
    workspaces: &ChatWorkspaces,
    chat_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    args: &aiden_json::Object,
) -> Result<String, String> {
    let service = approval_browser(workspaces).ok_or("Browser approval target is unavailable.")?;
    let turn = running_turn(&service, chat_id).ok_or("Browser approval target is unavailable.")?;
    let workspace_id = workspaces
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(chat_id)
        .map(|(id, _)| id.clone())
        .ok_or("Browser approval target is unavailable.")?;
    let args: Value = serde_json::from_str(&aiden_json::to_string(&aiden_json::Value::Object(args.clone())))
        .map_err(|e| e.to_string())?;
    let tab_id = args
        .get("tabId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| chat_browser_state(&service.get_state(&workspace_id), Some(chat_id)).active_tab_id);
    let Some(tab_id) = tab_id else {
        return Err("No current browser tab is available. Call browser_open first.".to_owned());
    };
    // The approval names the page: a hibernated tab opens its address first.
    service.wake_tab(&tab_id, true).map_err(|e| e.to_string())?;
    let target = service.approval_target(&workspace_id, Some(&tab_id), Some(chat_id))?;
    let approval =
        aiden_browser::policies::prepare_browser_tool_approval(tool_name, &args, target).map_err(|e| e.to_string())?;
    let summary = approval.summary.clone();
    let mut pinned = args;
    if let Some(obj) = pinned.as_object_mut() {
        obj.insert("tabId".to_owned(), Value::String(approval.target.tab_id.clone()));
    }
    turn.action.hold(tool_call_id, (approval, pinned));
    Ok(summary)
}

/// Registered browser file services by chat-workspace map address (as [`APPROVAL_BROWSERS`]).
static APPROVAL_FILES: std::sync::LazyLock<std::sync::Mutex<Vec<RegisteredFiles>>> =
    std::sync::LazyLock::new(Default::default);
/// A chat-workspace map address and its browser file service.
type RegisteredFiles = (usize, std::sync::Weak<BrowserFileService>);

/// Register the app's browser file service for its chat-workspace map
/// ([`prepare_browser_file_approval`]).
pub fn register_approval_files(workspaces: &Arc<ChatWorkspaces>, files: &Arc<BrowserFileService>) {
    let key = workspaces_key(workspaces);
    let mut all = APPROVAL_FILES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    all.retain(|(other, weak)| *other != key && weak.strong_count() > 0);
    all.push((key, Arc::downgrade(files)));
}

/// `browserFileService.prepare` when a `browser_open` / `browser_navigate` call names a local
/// document: the exact document + asset grant is prepared and kept for that call. Returns the
/// approval card summary when the document or an asset lies outside the workspace
/// (`requiresApproval`), `None` when the call may run without asking, or the reason to block it
/// ("Local preview access failed.").
pub fn prepare_browser_file_approval(
    workspaces: &ChatWorkspaces,
    chat_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    args: &aiden_json::Object,
) -> Result<Option<String>, String> {
    let Some(file) = aiden_browser::tools::browser_local_file_request(tool_name, args)? else { return Ok(None) };
    let Some(workspace_id) =
        workspaces.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(chat_id).map(|(id, _)| id.clone())
    else {
        return Ok(None);
    };
    let key = workspaces_key(workspaces);
    let files = APPROVAL_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(other, _)| *other == key)
        .and_then(|(_, weak)| weak.upgrade());
    let Some(files) = files else { return Ok(None) };
    let prepared = files.prepare(&workspace_id, &file.path, file.asset_paths.as_deref(), None)?;
    let summary = prepared.requires_approval.then(|| {
        format!(
            "Open this exact local document and its listed assets in Aiden's browser:\n{}",
            prepared.display_paths.join("\n")
        )
    });
    if let Some(turn) = approval_browser(workspaces).and_then(|service| running_turn(&service, chat_id)) {
        turn.file.hold(tool_call_id, prepared);
    }
    Ok(summary)
}

/// The URL a browser approval card names: the explicit tab, else the chat workspace's active tab
/// (`browserService.getApprovalTarget(workspaceId, tabId).url`).
pub fn approval_target_url(workspaces: &ChatWorkspaces, chat_id: &str, tab_id: Option<&str>) -> Option<String> {
    let service = approval_browser(workspaces)?;
    let workspace_id =
        workspaces.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(chat_id).map(|(id, _)| id.clone())?;
    let state = chat_browser_state(&service.get_state(&workspace_id), Some(chat_id));
    let tab_id = tab_id.map(str::to_owned).or(state.active_tab_id)?;
    let target = service.approval_target(&workspace_id, Some(&tab_id), Some(chat_id)).ok()?;
    Some(aiden_browser::core_helpers::browser_display_url(&target.url))
}

/// `prepareBrowserToolApproval(...).summary`: the action and the page it acts on
/// (`browserToolApprovalSummary(name)` + `\n` + the target tab's URL).
pub fn browser_approval_summary(
    workspaces: &ChatWorkspaces,
    chat_id: &str,
    tool_name: &str,
    args: &aiden_json::Object,
) -> String {
    let action = aiden_browser::tools::browser_tool_approval_summary(tool_name);
    match approval_target_url(workspaces, chat_id, args.get("tabId").and_then(aiden_json::Value::as_str)) {
        Some(url) => format!("{action}\n{url}"),
        None => action.to_owned(),
    }
}

/// Each turn's browser discovery gateway by browser service and chat (`browserDiscovery`).
#[allow(clippy::type_complexity)]
static BROWSER_DISCOVERIES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(usize, String), Arc<aiden_browser::discovery::BrowserDiscovery>>>,
> = std::sync::LazyLock::new(Default::default);

/// Remember `chat_id`'s current turn's browser gateway (a newer turn replaces it).
pub fn register_browser_discovery(
    service: &Arc<BrowserService>,
    chat_id: &str,
    discovery: aiden_browser::discovery::BrowserDiscovery,
) {
    let mut map = BROWSER_DISCOVERIES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    map.insert((service_key(service), chat_id.to_owned()), Arc::new(discovery));
}

/// `browserDiscovery.prepare(context)` for `chat_id`'s turn: discloses the browser tools (and
/// their untrusted-page guidance) once its `browser` gateway succeeded or the journal holds it.
pub fn prepare_browser_discovery(
    service: &Arc<BrowserService>,
    chat_id: &str,
    context: aiden_agent_core::AgentContext,
) -> aiden_agent_core::AgentContext {
    let discovery = BROWSER_DISCOVERIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&(service_key(service), chat_id.to_owned()))
        .cloned();
    match discovery {
        Some(discovery) => discovery.prepare(context),
        None => context,
    }
}
