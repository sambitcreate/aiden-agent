//! `design_inspect` in a turn (`inspectApp` in `llm-client.ts`): a fresh load of a live frame's
//! route in a page nobody sees, read by [`run_design_inspect`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_browser::engine::BrowserEngine;
use aiden_design_canvas::app_frames::app_export_core::ExportRegistry;
use aiden_design_canvas::app_frames::app_inspect::{
    AppInspectWindow, AppInspectWindowDeps, DesignInspectError, DesignInspectOutcome, RunDesignInspectDeps,
    RunDesignInspectInput, run_design_inspect,
};
use aiden_design_canvas::app_frames::app_inspect_core as core;
use aiden_design_canvas::app_frames::running_app_origin::{
    AppOriginOwner, BoardOriginOwner, BoardServerTag, RunningAppProvider, RunningAppServers, RunningBoardProvider,
};
use aiden_design_canvas::app_frames::support::AbortController;
use aiden_design_canvas::app_server_b::server_main::DesignAppServers;
use aiden_design_canvas::canvas_store::store::BoxFuture;
use aiden_design_canvas::canvas_tools::tools::inspect_format as tool;
use aiden_design_canvas::canvas_tools::tools::{CanvasToolExecError, InspectAppFn};
use aiden_design_canvas::components::board_server_main::DesignBoardServers;
use aiden_design_canvas::components::common::DesignBoardSnapshot;
use aiden_design_canvas::design_md::locate::locate_design_md;
use aiden_design_canvas::design_md::reader::{DesignMdReadOptions, DesignMdState, DesignMdToken};
use aiden_design_canvas::design_md::support::read_canvas_config;
use aiden_design_core::design_app::DesignAppsSnapshot;
use aiden_design_core::design_tokens::DesignMdTokenWire;

use super::hidden_pages::{InspectPage, InspectRequests};
use super::runtime::DesktopDesignRuntime;

struct Apps(DesignAppServers);

impl RunningAppProvider for Apps {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignAppsSnapshot> {
        Box::pin(async move {
            let snap = self.0.snapshot(workspace_id).await;
            DesignAppsSnapshot {
                workspace_id: snap.workspace_id,
                target: snap.target,
                apps: snap.apps,
                candidates: snap.candidates,
                chosen: snap.chosen,
            }
        })
    }
    fn app_for_origin(&self, origin: &str) -> Option<AppOriginOwner> {
        self.0.app_for_origin(origin).map(|(workspace_id, app_root)| AppOriginOwner { workspace_id, app_root })
    }
}

struct Boards(DesignBoardServers);

impl RunningBoardProvider for Boards {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignBoardSnapshot> {
        Box::pin(async move { self.0.snapshot(workspace_id).await })
    }
    fn board_for_origin(&self, origin: &str) -> Option<BoardOriginOwner> {
        let board = self.0.board_for_origin(origin)?;
        Some(BoardOriginOwner {
            workspace_id: board.workspace_id,
            app_root: board.app_root,
            server: BoardServerTag::Board,
        })
    }
}

fn target_of(target: tool::AppInspectTarget) -> core::AppInspectTarget {
    match target {
        tool::AppInspectTarget::Selector(selector) => core::AppInspectTarget::Selector(selector),
        tool::AppInspectTarget::Point { x, y } => core::AppInspectTarget::Point { x, y },
    }
}

fn result_of(result: core::AppInspectResult) -> tool::AppInspectResult {
    let size = |n: i64| u32::try_from(n).unwrap_or_default();
    tool::AppInspectResult {
        matched: result.matched,
        elements: result
            .elements
            .into_iter()
            .map(|entry| tool::AppInspectElement {
                element: entry.element,
                resolved: entry.resolved.map(|at| tool::ResolvedInspectSource {
                    path: at.path,
                    line: at.line.and_then(|line| u32::try_from(line).ok()),
                }),
            })
            .collect(),
        token_set: result.token_set,
        picture: result.picture.map(|picture| tool::AppInspectPicture {
            data: picture.data,
            mime_type: picture.mime_type.to_owned(),
            width: size(picture.width),
            height: size(picture.height),
            covered: picture.covered.map(|at| (size(at.width), size(at.height))),
            unmappable: picture.unmappable,
        }),
        picture_error: result.picture_error.map(|error| match error {
            core::AppInspectPictureError::Empty => tool::AppInspectPictureError::Empty,
            core::AppInspectPictureError::TooLarge => tool::AppInspectPictureError::TooLarge,
            core::AppInspectPictureError::NotMounted => tool::AppInspectPictureError::NotMounted,
            core::AppInspectPictureError::Failed => tool::AppInspectPictureError::Failed,
        }),
    }
}

fn error_of(error: DesignInspectError) -> tool::DesignInspectErrorKind {
    use tool::DesignInspectErrorKind as Kind;
    match error {
        DesignInspectError::AppNotRunning => Kind::AppNotRunning,
        DesignInspectError::Busy => Kind::Busy,
        DesignInspectError::NotSettled => Kind::NotSettled,
        DesignInspectError::InvalidSelector => Kind::InvalidSelector,
        DesignInspectError::NoPage => Kind::NoPage,
        DesignInspectError::Unreadable => Kind::Unreadable,
        DesignInspectError::PictureFailed => Kind::PictureFailed,
    }
}

fn token_wire(token: DesignMdToken) -> DesignMdTokenWire {
    DesignMdTokenWire {
        path: token.path,
        kind: token.kind,
        value: token.value,
        parts: token
            .parts
            .and_then(|parts| serde_json::to_value(parts).ok().and_then(|v| serde_json::from_value(v).ok())),
    }
}

/// The workspace's running apps and boards.
pub(super) fn running_servers(runtime: &DesktopDesignRuntime) -> RunningAppServers {
    RunningAppServers {
        apps: Arc::new(Apps(runtime.app_servers.clone())),
        boards: Some(Arc::new(Boards(runtime.board_servers.clone()))),
    }
}

/// How one read opens its page, which nobody sees, and the registry that knows its requests.
pub(super) fn hidden_window(
    runtime: &DesktopDesignRuntime,
    engine: Arc<dyn BrowserEngine>,
) -> (Arc<InspectRequests>, AppInspectWindowDeps) {
    let open: Arc<Mutex<Option<Arc<InspectPage>>>> = Arc::default();
    let registry = Arc::new(InspectRequests(Arc::clone(&open)));
    let broker = Arc::clone(&runtime.page_broker);
    let deps = AppInspectWindowDeps {
        create_window: Arc::new(move |options| {
            let page = Arc::new(InspectPage::new(Arc::clone(&engine), Arc::clone(&broker), &options));
            *open.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&page));
            page as Arc<dyn AppInspectWindow>
        }),
        zoom_gate: None,
        timeout_ms: None,
        quiet_ms: None,
        schedule: None,
        picture_retry_delay_ms: None,
        picture_max_bytes: None,
        clock: None,
    };
    (registry, deps)
}

/// The turn's `inspectApp` for a workspace folder.
pub(super) fn inspect_app_for(runtime: &Arc<DesktopDesignRuntime>, workspace_root: PathBuf) -> InspectAppFn {
    let runtime = Arc::clone(runtime);
    Arc::new(move |input| {
        let (runtime, root) = (Arc::clone(&runtime), workspace_root.clone());
        Box::pin(async move {
            let Some(engine) = runtime.browser_engine() else {
                return Ok(Err(tool::DesignInspectErrorKind::NoPage));
            };
            let (registry, inspect_window) = hidden_window(&runtime, engine);
            let deps = RunDesignInspectDeps {
                servers: running_servers(&runtime),
                // The pages' session is in memory: no service worker outlives the engine.
                clear_settled: None,
                registry: Arc::new(move || Some(Arc::clone(&registry) as Arc<dyn ExportRegistry>)),
                inspect_window,
                resolve_source: None,
                design_md_tokens: Some({
                    let reader = Arc::clone(&runtime.design_md_reader);
                    Arc::new(move |root: String, app_root: String, _signal| {
                        let reader = Arc::clone(&reader);
                        Box::pin(async move {
                            let root = PathBuf::from(root);
                            let at = root.clone();
                            let config = tokio::task::spawn_blocking(move || read_canvas_config(&at)).await.ok()?;
                            let located = locate_design_md(&root, &app_root, config.as_ref(), None).await.ok()?;
                            let options = DesignMdReadOptions { report: false, ..DesignMdReadOptions::default() };
                            match reader.read(&root, &located, options).await.ok()? {
                                DesignMdState::Ok(state) => Some(state.tokens.into_iter().map(token_wire).collect()),
                                _ => None,
                            }
                        })
                    })
                }),
                slot_schedule: None,
                slot_wait_ms: None,
            };
            let abort = AbortController::new();
            let run = run_design_inspect(
                RunDesignInspectInput {
                    workspace_id: input.workspace_id,
                    workspace_root: root.to_string_lossy().into_owned(),
                    frame: input.frame,
                    target: input.target.map(target_of),
                    limit: input.limit,
                    picture: input.picture == Some(true),
                    signal: Some(abort.signal()),
                },
                deps,
            );
            let stopped = async {
                match input.signal {
                    // The tool's token can only be asked, not waited on.
                    Some(token) => {
                        while !token.is_aborted() {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::pin!(run);
            let outcome = tokio::select! {
                outcome = &mut run => outcome,
                () = stopped => {
                    abort.abort();
                    run.await
                }
            };
            match outcome {
                DesignInspectOutcome::Ok(result) => Ok(Ok(result_of(result))),
                DesignInspectOutcome::Err(error) => Ok(Err(error_of(error))),
                DesignInspectOutcome::Aborted => {
                    Err(CanvasToolExecError::Aborted("The operation was aborted.".to_owned()))
                }
            }
        })
    })
}
