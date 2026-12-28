//! A design turn's DESIGN.md (`mdTurn` in `llm-client.ts`): the `design_system` tool, the line
//! `canvas_read` carries, and at the turn's end the Styles frame of a draft the turn wrote.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_design_canvas::app_frames::app_export_core::ExportRegistry;
use aiden_design_canvas::app_frames::app_inspect::{
    DraftRoutesResult, DraftTokensDeps, DraftTokensOutcome, read_app_tokens_for_draft,
};
use aiden_design_canvas::app_frames::support::AbortController;
use aiden_design_canvas::app_server_b::server_main::DesignAppRoutesResult;
use aiden_design_canvas::canvas_store::offer_log::OfferLogOptions;
use aiden_design_canvas::canvas_store::store::BoxFuture;
use aiden_design_canvas::canvas_tools::handlers::DesignWorkspacePermission;
use aiden_design_canvas::canvas_tools::tools::DesignMdLineFn;
use aiden_design_canvas::design_md::draft::LiveVarsPayload;
use aiden_design_canvas::design_md::locate::create_design_app_roots;
use aiden_design_canvas::design_md::offers::DesignMdOffers;
use aiden_design_canvas::design_md::support::CancellationToken;
use aiden_design_canvas::design_md::tool::{LiveTokensFn, StillAvailableFn};
use aiden_design_canvas::design_md::turn::{DesignMdTurn, DesignMdTurnDeps, PlaceStylesFn, create_design_md_turn};
use aiden_design_canvas::design_md::turn_wiring::DesignNoteTurn;

use super::inspect_app::{hidden_window, running_servers};
use super::runtime::DesktopDesignRuntime;
use super::tools::{DesignTurnToolsInput, place_turn_styles};

/// The DESIGN.md glue of one chat's turn.
pub struct ChatDesignMdTurn {
    pub turn: DesignMdTurn,
    /// Drafts the turn wrote and has not reported yet (`design_md_drafted`).
    written: Arc<AtomicUsize>,
}

impl ChatDesignMdTurn {
    pub(super) fn new(runtime: &Arc<DesktopDesignRuntime>, input: &DesignTurnToolsInput) -> Self {
        let written = Arc::new(AtomicUsize::new(0));
        let reported = Arc::clone(&written);
        // The runtime keeps the turn until it ends, so the turn must not keep the runtime.
        let weak = Arc::downgrade(runtime);
        let turn = create_design_md_turn(DesignMdTurnDeps {
            workspace_root: input.workspace_root.clone(),
            reader: Arc::clone(&runtime.design_md_reader) as _,
            offers: Arc::new(DesignMdOffers::new(OfferLogOptions::for_file(
                runtime.data_dir.join("design-md-offers.json"),
            ))),
            app_roots: create_design_app_roots(None).into_fn(),
            config: None,
            still_available: Some(still_available(weak.clone(), input)),
            offerable: input.offerable,
            ask_offered: input.ask_offered,
            report: Some(Arc::new(move |_, _| {
                reported.fetch_add(1, Ordering::AcqRel);
            })),
            log: Some(Arc::new(|message, error| eprintln!("aiden: {message} {}", error.unwrap_or_default()))),
            draft_for: None,
            live_tokens: input.attended.then(|| live_tokens(weak.clone(), input.workspace_id.clone())),
            place_styles: (input.attended && input.may_place_frames).then(|| place_styles(weak, input)),
            budget_ms: None,
        });
        Self { turn, written }
    }

    /// The turn is over: `delivered` when it ended normally. Returns how many drafts it wrote.
    pub(super) async fn settle(&self, delivered: bool) -> usize {
        self.turn.settle(delivered).await;
        self.written.swap(0, Ordering::AcqRel)
    }
}

impl DesignNoteTurn for ChatDesignMdTurn {
    fn status_sentence<'a>(&'a self, signal: Option<&'a CancellationToken>) -> BoxFuture<'a, String> {
        Box::pin(self.turn.status_sentence(signal))
    }

    fn settle<'a>(&'a self, delivered: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.turn.settle(delivered).await;
            Ok(())
        })
    }
}

/// `designMdLine`: what `canvas_read` says about the app's DESIGN.md.
pub(super) fn design_md_line(turn: Arc<ChatDesignMdTurn>) -> DesignMdLineFn {
    Arc::new(move |_signal| {
        let turn = Arc::clone(&turn);
        Box::pin(async move { turn.turn.canvas_read_line(None).await })
    })
}

/// `canvasStillAvailable`: design mode still on, the same folder, access kept.
pub(super) fn still_available(runtime: Weak<DesktopDesignRuntime>, input: &DesignTurnToolsInput) -> StillAvailableFn {
    let (chat, workspace, root) = (input.chat_id.clone(), input.workspace_id.clone(), input.workspace_root.clone());
    Arc::new(move || {
        let available = runtime.upgrade().is_some_and(|runtime| {
            runtime.chat_record(&chat).is_some_and(|c| c.design_mode)
                && runtime.workspace_record(&workspace).is_some_and(|ws| {
                    ws.permission != DesignWorkspacePermission::None && ws.folder_path.as_ref() == Some(&root)
                })
        });
        Box::pin(async move { available })
    })
}

/// `placeStyles`: the first written draft lands as a Styles frame on the turn's page.
fn place_styles(runtime: Weak<DesktopDesignRuntime>, input: &DesignTurnToolsInput) -> PlaceStylesFn {
    let available = still_available(runtime.clone(), input);
    let (chat, workspace, view) = (input.chat_id.clone(), input.workspace_id.clone(), input.view_state.clone());
    Arc::new(move |app_root| {
        let (runtime, available) = (runtime.clone(), Arc::clone(&available));
        let (chat, workspace, view) = (chat.clone(), workspace.clone(), view.clone());
        Box::pin(async move {
            let Some(runtime) = runtime.upgrade() else { return Ok(()) };
            if available().await {
                let pages = runtime.turn_pages(&chat, view);
                place_turn_styles(&runtime, &chat, &workspace, &app_root, &pages).await;
            }
            Ok(())
        })
    })
}

/// `liveTokens`: the running app's root variables, from a page of its own that nobody sees.
fn live_tokens(runtime: Weak<DesktopDesignRuntime>, workspace_id: String) -> LiveTokensFn {
    Arc::new(move |app_root: String, signal: Option<CancellationToken>| {
        let (runtime, workspace_id) = (runtime.clone(), workspace_id.clone());
        Box::pin(async move {
            let Some(runtime) = runtime.upgrade() else { return Ok(None) };
            let Some(engine) = runtime.browser_engine() else { return Ok(None) };
            let (registry, inspect_window) = hidden_window(&runtime, engine);
            let servers = runtime.app_servers.clone();
            let deps = DraftTokensDeps {
                servers: running_servers(&runtime),
                list_routes: Arc::new(move |workspace, root| {
                    let servers = servers.clone();
                    Box::pin(async move {
                        Ok(match servers.routes(&workspace, Some(&root)).await {
                            DesignAppRoutesResult::Routes(list) => {
                                DraftRoutesResult::Routes(list.routes.into_iter().map(|entry| entry.route).collect())
                            }
                            _ => DraftRoutesResult::Unavailable,
                        })
                    })
                }),
                // The pages' session is in memory: no service worker outlives the engine.
                clear_settled: None,
                registry: Arc::new(move || Some(Arc::clone(&registry) as Arc<dyn ExportRegistry>)),
                inspect_window,
                schedule: None,
                clock: None,
            };
            let abort = AbortController::new();
            let abort_signal = abort.signal();
            let read = read_app_tokens_for_draft(deps, &workspace_id, &app_root, Some(&abort_signal));
            tokio::pin!(read);
            let stopped = async {
                match &signal {
                    Some(signal) => signal.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            let outcome = tokio::select! {
                outcome = &mut read => outcome,
                () = stopped => {
                    abort.abort();
                    read.await
                }
            };
            match outcome {
                DraftTokensOutcome::Some(tokens) => {
                    Ok(Some(LiveVarsPayload { vars: tokens.vars, root_font_size: tokens.root_font_size }))
                }
                DraftTokensOutcome::None => Ok(None),
                DraftTokensOutcome::Aborted => Err("The operation was aborted.".to_owned()),
            }
        })
    })
}

/// The turns under way, by chat.
#[derive(Default)]
pub struct ChatDesignMdTurns(Mutex<std::collections::HashMap<String, Arc<ChatDesignMdTurn>>>);

impl ChatDesignMdTurns {
    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Arc<ChatDesignMdTurn>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The chat's turn, made on first use: a turn's tools may be built again while it runs.
    pub(super) fn of(
        &self,
        runtime: &Arc<DesktopDesignRuntime>,
        input: &DesignTurnToolsInput,
    ) -> Arc<ChatDesignMdTurn> {
        let mut turns = self.lock();
        let turn =
            turns.entry(input.chat_id.clone()).or_insert_with(|| Arc::new(ChatDesignMdTurn::new(runtime, input)));
        Arc::clone(turn)
    }

    pub(crate) fn take(&self, chat_id: &str) -> Option<Arc<ChatDesignMdTurn>> {
        self.lock().remove(chat_id)
    }
}
