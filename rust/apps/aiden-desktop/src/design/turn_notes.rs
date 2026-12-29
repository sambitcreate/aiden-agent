//! What a design turn tells the model about the canvas on its own (`canvasStatusLine`,
//! `createWrittenPageInspector` and `enteredCanvasTools` in `llm-client.ts`): the canvas in one
//! line at the first request that has it, and a report on each page the model just wrote.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_agent_core::{AfterToolCallContext, AfterToolCallResult, AgentContext, AgentError, CancelSignal};
use aiden_agent_runtime::RuntimeExtension;
use aiden_chat_orchestration::prompt::design_notes::{
    WrittenPageReport, with_canvas_status_note, with_design_inspect_note,
};
use aiden_chat_orchestration::request_notes::TurnNotes;
use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::canvas_store::written_pages::{RouteWrittenFileSinks, route_written_file};
use aiden_design_canvas::canvas_tools::inspect::{DESIGN_PAGE_INSPECT_WAIT_MS, WrittenInspectFn, WrittenPageInspector};
use aiden_design_canvas::design_md::support::CancellationToken;
use aiden_design_canvas::design_md::turn_wiring::create_design_note_offers;
use aiden_design_core::canvas_summary::canvas_prompt_line;
use aiden_design_core::schema::frame_showing_design_page;
use async_trait::async_trait;

use super::design_md_turn::still_available;
use super::inspect_page::inspect_frame;
use super::runtime::DesktopDesignRuntime;
use super::tools::DesignTurnToolsInput;

/// One chat's turn: what its design tools are built from, and what it already said.
pub(crate) struct CanvasTurn {
    input: DesignTurnToolsInput,
    /// The canvas line went out (`canvasStatusNoted`).
    noted: AtomicBool,
    /// Checks the pages the model writes; `None` when the turn may not place frames.
    pages: Option<WrittenPageInspector>,
    over: Arc<AtomicBool>,
}

impl CanvasTurn {
    fn new(runtime: &Arc<DesktopDesignRuntime>, input: DesignTurnToolsInput) -> Self {
        let over = Arc::new(AtomicBool::new(false));
        let pages = (input.attended && input.may_place_frames).then(|| {
            let inspect = inspect_written(Arc::downgrade(runtime), input.clone(), Arc::clone(&over));
            let quiet = Arc::clone(&over);
            let failed = Arc::new(move |path: &str, error: &str| {
                if !quiet.load(Ordering::Acquire) {
                    eprintln!("aiden: could not inspect the design page {path} after it was written: {error}");
                }
            });
            WrittenPageInspector::new(inspect, failed)
        });
        Self { input, noted: AtomicBool::new(false), pages, over }
    }
}

impl Drop for CanvasTurn {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
    }
}

/// `createWrittenPageInspector`'s `inspect`: the frame showing the page on the page the person is
/// looking at, drawn as text only.
fn inspect_written(
    runtime: Weak<DesktopDesignRuntime>,
    input: DesignTurnToolsInput,
    over: Arc<AtomicBool>,
) -> WrittenInspectFn {
    let input = Arc::new(input);
    Arc::new(move |path: String| {
        let (runtime, input, over) = (runtime.clone(), Arc::clone(&input), Arc::clone(&over));
        Box::pin(async move {
            let available = still_available(runtime.clone(), &input);
            let Some(runtime) = runtime.upgrade().filter(|_| !over.load(Ordering::Acquire)) else { return Ok(None) };
            if !available().await {
                return Ok(None);
            }
            let read = runtime.chat_canvases.get(&input.chat_id, None).await.map_err(|error| error.to_string())?;
            let pages = runtime.turn_pages(&input.chat_id, input.view_state.clone());
            let view = pages.view(&read.doc, &read.workspace_id).await.map_err(|error| error.to_string())?;
            let Some(frame) = frame_showing_design_page(&read.doc, &path, Some(&view.page_id)) else {
                return Ok(None);
            };
            let seen = inspect_frame(&runtime, &input, frame, None, false).await?;
            Ok(Some((frame.id.clone(), seen.findings)))
        })
    })
}

/// The turns under way, by chat.
#[derive(Default)]
pub(crate) struct CanvasTurns(Mutex<HashMap<String, Arc<CanvasTurn>>>);

impl CanvasTurns {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<CanvasTurn>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The chat's turn may hold the canvas, with design mode on or off.
    pub(crate) fn begin(&self, runtime: &Arc<DesktopDesignRuntime>, input: DesignTurnToolsInput) {
        let turn = Arc::new(CanvasTurn::new(runtime, input));
        let before = self.lock().insert(turn.input.chat_id.clone(), turn);
        drop(before);
    }

    /// The chat's turn is over, or a new one starts: nothing of it is told any more.
    pub(crate) fn end(&self, chat_id: &str) {
        let before = self.lock().remove(chat_id);
        drop(before);
    }

    /// Forgets every turn: their mode switch reaches the chat service.
    pub(super) fn clear(&self) {
        let before = std::mem::take(&mut *self.lock());
        drop(before);
    }

    fn of(&self, chat_id: &str) -> Option<Arc<CanvasTurn>> {
        self.lock().get(chat_id).cloned()
    }

    /// What the chat's turn needs to declare the canvas tools it started without
    /// (`heldCanvasTools`).
    pub(super) fn held(&self, chat_id: &str) -> Option<DesignTurnToolsInput> {
        self.of(chat_id).filter(|turn| !turn.input.design_mode).map(|turn| turn.input.clone())
    }
}

/// The desktop's [`TurnNotes`].
pub(crate) struct CanvasNotes(pub(crate) Arc<DesktopDesignRuntime>);

impl CanvasNotes {
    /// `canvasStatusLine`: the canvas in one line, with this chat's own comments counted, and what
    /// DESIGN.md says.
    async fn line(&self, input: &DesignTurnToolsInput) -> Option<String> {
        let read = async {
            let read = self.0.chat_canvases.get(&input.chat_id, None).await?;
            let pages = self.0.turn_pages(&input.chat_id, input.view_state.clone());
            let view = pages.view(&read.doc, &read.workspace_id).await?;
            Ok::<_, aiden_design_canvas::canvas_store::store::DesignCanvasStoreError>((read.doc, view))
        };
        let (mut doc, view) = match read.await {
            Ok(read) => read,
            Err(error) => {
                eprintln!("aiden: could not read the design canvas for its status note: {error}");
                return None;
            }
        };
        // The canvas is shared by the workspace's chats; the comment count is this chat's own.
        doc.comments.retain(|comment| comment.chat_id.as_deref() == Some(input.chat_id.as_str()));
        let selection = input.view_state.as_ref().map(|view| view.selection.as_slice());
        let line = canvas_prompt_line(&doc, Some(&view), selection);
        let md_turn = input.design_live.then(|| self.0.design_md_turns.of(&self.0, input) as _);
        // The turn's end settles the offer (`settle_design_md_turn`).
        let offers =
            create_design_note_offers(input.design_live, md_turn, CancellationToken::new(), Arc::new(|_, _| {}));
        Some(offers.status_line(&line).await)
    }
}

#[async_trait]
impl TurnNotes for CanvasNotes {
    async fn first_request_line(&self, chat_id: &str) -> Option<String> {
        let turn = self.0.canvas_turns.of(chat_id)?;
        if !turn.input.design_mode || turn.noted.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.line(&turn.input).await
    }

    async fn next_request(&self, chat_id: &str, mut context: AgentContext, signal: &CancelSignal) -> AgentContext {
        let Some(turn) = self.0.canvas_turns.of(chat_id) else { return context };
        let now = SystemClock::new().now_ms() as f64;
        let on = turn.input.design_mode || self.0.entered_canvas_tools(chat_id).is_some();
        if on && !turn.noted.swap(true, Ordering::AcqRel) {
            let line = tokio::select! {
                line = self.line(&turn.input) => line,
                () = signal.cancelled() => None,
            };
            if let Some(line) = line {
                context.messages = with_canvas_status_note(&context.messages, &line, now).0;
            }
        }
        // Pages written in the last step come back inspected before the next request.
        if let Some(pages) = &turn.pages {
            let reports = tokio::select! {
                reports = pages.take(DESIGN_PAGE_INSPECT_WAIT_MS, None) => reports,
                () = signal.cancelled() => Vec::new(),
            };
            let reports: Vec<WrittenPageReport> = reports
                .into_iter()
                .map(|report| WrittenPageReport {
                    path: report.path,
                    frame_id: report.frame_id,
                    findings: report.findings,
                })
                .collect();
            context.messages = with_design_inspect_note(&context.messages, &reports, now);
        }
        context
    }
}

/// Hands the pages the model writes to the turn's check (`inspectWrittenPage`). Declares no tools
/// and never changes a result.
struct WrittenPagesExtension(Arc<CanvasTurn>);

#[async_trait]
impl RuntimeExtension for WrittenPagesExtension {
    fn id(&self) -> &str {
        "aiden.design-written-pages"
    }

    async fn after_tool_call(&self, call: AfterToolCallContext<'_>) -> Result<Option<AfterToolCallResult>, AgentError> {
        if let Some(pages) = self.0.pages.as_ref().filter(|_| !call.is_error) {
            let mut check = |path: String| pages.written(&path);
            let sinks = RouteWrittenFileSinks { inspect_page: Some(&mut check), ..RouteWrittenFileSinks::default() };
            route_written_file(&call.tool_call.name, call.result.details.as_ref(), sinks);
        }
        Ok(None)
    }
}

/// What follows the files the model writes in this turn: the check of a design page, and with live
/// apps the frame of a route or a component card.
pub fn written_file_extensions(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    workspace_id: &str,
    root: std::path::PathBuf,
) -> Vec<Arc<dyn RuntimeExtension>> {
    // A turn no window attends (a scheduled run, a goal round off screen) places nothing.
    let Some(turn) = runtime.canvas_turns.of(chat_id).filter(|turn| turn.pages.is_some()) else { return Vec::new() };
    let mut extensions: Vec<Arc<dyn RuntimeExtension>> = vec![Arc::new(WrittenPagesExtension(turn))];
    if let Some(routes) = super::tools::WrittenRoutesExtension::for_turn(runtime, chat_id, workspace_id, root) {
        extensions.push(routes);
    }
    extensions
}
