//! Per-turn `DESIGN.md` glue for a design-mode turn (R5–R7, S241)
//! (`main/services/design-canvas/design-md/turn.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::design_md::locate::{DesignAppRootsFn, locate_design_md};
use crate::design_md::offers::{DesignMdOffer, DesignMdOffers};
use crate::design_md::reader::{DesignMdReadOptions, DesignMdState};
use crate::design_md::status::design_md_status_sentence;
use crate::design_md::support::{CancellationToken, read_canvas_config, resolve_path_lexical};
use crate::design_md::tool::{
    ConfigLoaderFn, DesignSystemReader, DesignSystemTool, DesignSystemToolDeps, DraftForFn, DraftedNotification,
    LiveTokensFn, StillAvailableFn, create_design_system_tool,
};

/// Transcript section key for the design-mode prompt.
pub const DESIGN_MODE_SECTION: &str = "design-mode";
/// Default status-note sentence budget (3 seconds).
pub const DESIGN_MD_SENTENCE_BUDGET_MS: u64 = 3_000;

/// Async callback placing a Styles frame for a drafted app root at turn end.
pub type PlaceStylesFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Offer tracker trait used by [`create_design_md_turn`] (implemented by [`DesignMdOffers`]).
pub trait DesignMdOfferStore: Send + Sync {
    /// Claim an offer for `(workspace_root, app_root)` if due.
    fn offer_for<'a>(
        &'a self,
        workspace_root: &'a std::path::Path,
        app_root: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<DesignMdOffer>> + Send + 'a>>;

    /// Settle a claimed offer key.
    fn settle<'a>(&'a self, key: &'a str, delivered: bool) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

impl DesignMdOfferStore for DesignMdOffers {
    fn offer_for<'a>(
        &'a self,
        workspace_root: &'a std::path::Path,
        app_root: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<DesignMdOffer>> + Send + 'a>> {
        Box::pin(DesignMdOffers::offer_for(self, workspace_root, app_root))
    }

    fn settle<'a>(&'a self, key: &'a str, delivered: bool) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(DesignMdOffers::settle(self, key, delivered))
    }
}

/// Analytics properties for `design_md_drafted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignMdDraftedEvent {
    /// Always `"app"`.
    pub source: &'static str,
}

/// Analytics reporter callback for `design_md_drafted`.
pub type DraftReportFn = Arc<dyn Fn(&str, DesignMdDraftedEvent) + Send + Sync>;
/// Optional turn logger callback.
pub type TurnLogFn = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

/// Dependencies for [`create_design_md_turn`].
pub struct DesignMdTurnDeps {
    /// Workspace root directory.
    pub workspace_root: PathBuf,
    /// `DESIGN.md` reader.
    pub reader: Arc<dyn DesignSystemReader>,
    /// Shared per-install offer store.
    pub offers: Arc<dyn DesignMdOfferStore>,
    /// App roots resolver.
    pub app_roots: DesignAppRootsFn,
    /// Optional `.aiden/canvas.json` loader.
    pub config: Option<ConfigLoaderFn>,
    /// Optional availability check.
    pub still_available: Option<StillAvailableFn>,
    /// True when the chat could write a drafted `DESIGN.md`.
    pub offerable: bool,
    /// True when `ask_user_question` is offered this turn.
    pub ask_offered: bool,
    /// Optional analytics reporter for `design_md_drafted`.
    pub report: Option<DraftReportFn>,
    /// Optional logger for timeouts, read errors, and placement failures.
    pub log: Option<TurnLogFn>,
    /// Optional custom draft generator.
    pub draft_for: Option<DraftForFn>,
    /// Optional live CSS variable probe for `design_system draft`.
    pub live_tokens: Option<LiveTokensFn>,
    /// Optional Styles frame placement hook for the first written draft.
    pub place_styles: Option<PlaceStylesFn>,
    /// Optional status-note budget in ms (defaults to [`DESIGN_MD_SENTENCE_BUDGET_MS`]).
    pub budget_ms: Option<u64>,
}

struct TurnState {
    drafted: IndexMap<String, String>,
    reported: HashSet<String>,
    placed: bool,
    offered: Vec<String>,
}

/// Per-turn `DESIGN.md` runtime handle (`DesignMdTurn`).
pub struct DesignMdTurn {
    /// The turn's `design_system` tool.
    pub tool: DesignSystemTool,
    workspace_root: PathBuf,
    reader: Arc<dyn DesignSystemReader>,
    offers: Arc<dyn DesignMdOfferStore>,
    app_roots: DesignAppRootsFn,
    config: ConfigLoaderFn,
    offerable: bool,
    ask_offered: bool,
    report: Option<DraftReportFn>,
    log: Option<TurnLogFn>,
    place_styles: Option<PlaceStylesFn>,
    budget_ms: u64,
    state: Arc<Mutex<TurnState>>,
}

struct ComposeContext {
    workspace_root: PathBuf,
    reader: Arc<dyn DesignSystemReader>,
    offers: Arc<dyn DesignMdOfferStore>,
    app_roots: DesignAppRootsFn,
    config: ConfigLoaderFn,
    offerable: bool,
    ask_offered: bool,
}

async fn compose_sentence(
    ctx: ComposeContext,
    with_offer: bool,
    signal: CancellationToken,
) -> Result<(String, Option<String>), String> {
    let current = (ctx.config)().await;
    let roots_res = (ctx.app_roots)(ctx.workspace_root.clone(), current.clone(), Some(signal.clone()))
        .await
        .map_err(|e| e.message)?;

    // Read all roots concurrently.
    let mut futs = Vec::with_capacity(roots_res.roots.len());
    for app_root in &roots_res.roots {
        let ws = ctx.workspace_root.clone();
        let root = app_root.clone();
        let cfg = current.clone();
        let sig = signal.clone();
        let reader = Arc::clone(&ctx.reader);
        futs.push(async move {
            let located = locate_design_md(&ws, &root, cfg.as_ref(), Some(&sig)).await.map_err(|e| e.message)?;
            let state = reader
                .read(
                    &ws,
                    &located,
                    DesignMdReadOptions { report: true, signal: Some(sig), component_refs_app_root: None },
                )
                .await
                .map_err(|e| e.message)?;
            Ok::<(String, DesignMdState), String>((root, state))
        });
    }

    let mut entries = Vec::with_capacity(futs.len());
    let results = futures_join_all(futs).await;
    for res in results {
        entries.push(res?);
    }

    let mut offer: Option<DesignMdOffer> = None;
    if with_offer && ctx.offerable && ctx.ask_offered {
        for (app_root, state) in &entries {
            if matches!(state, DesignMdState::Missing { .. })
                && let Some(found) = ctx.offers.offer_for(&ctx.workspace_root, app_root).await
            {
                offer = Some(found);
                break;
            }
        }
    }

    let entry_refs: Vec<(&str, &DesignMdState)> = entries.iter().map(|(r, s)| (r.as_str(), s)).collect();
    let text = design_md_status_sentence(&entry_refs, roots_res.more, offer.as_ref().map(|o| o.sentence.as_str()));
    Ok((text, offer.map(|o| o.key)))
}

impl DesignMdTurn {
    async fn sentence(&self, with_offer: bool, signal: Option<&CancellationToken>) -> String {
        let controller = CancellationToken::new();
        if signal.is_some_and(CancellationToken::is_aborted) {
            controller.abort();
        }
        let budget = tokio::time::sleep(Duration::from_millis(self.budget_ms));
        tokio::pin!(budget);

        // Run compose in a spawned task so on timeout or abort any claimed offer key is still
        // settled `false` rather than leaked when the caller future is dropped.
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let offers_for_late = Arc::clone(&self.offers);
        let ctx = ComposeContext {
            workspace_root: self.workspace_root.clone(),
            reader: Arc::clone(&self.reader),
            offers: Arc::clone(&self.offers),
            app_roots: Arc::clone(&self.app_roots),
            config: Arc::clone(&self.config),
            offerable: self.offerable,
            ask_offered: self.ask_offered,
        };
        let task_signal = controller.clone();
        tokio::spawn(async move {
            let res = compose_sentence(ctx, with_offer, task_signal).await;
            if let Err(Ok((_, Some(key)))) = tx.send(res) {
                offers_for_late.settle(&key, false).await;
            }
        });

        let caller_cancel = async {
            match signal {
                Some(sig) => sig.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(caller_cancel);

        tokio::select! {
            biased;
            () = &mut caller_cancel => {
                controller.abort();
                rx.close();
                if let Ok(Ok((_, Some(key)))) = rx.try_recv() {
                    self.offers.settle(&key, false).await;
                }
                String::new()
            }
            () = &mut budget => {
                controller.abort();
                rx.close();
                if let Ok(Ok((_, Some(key)))) = rx.try_recv() {
                    self.offers.settle(&key, false).await;
                }
                if let Some(ref log) = self.log {
                    log("The app's DESIGN.md took too long for the canvas note; it's left out this time.", None);
                }
                String::new()
            }
            recv = &mut rx => {
                match recv {
                    Ok(Ok((text, maybe_key))) => {
                        if let Some(key) = maybe_key
                            && let Ok(mut st) = self.state.lock()
                        {
                            st.offered.push(key);
                        }
                        text
                    }
                    Ok(Err(err)) => {
                        if !signal.is_some_and(CancellationToken::is_aborted)
                            && let Some(ref log) = self.log
                        {
                            log("Could not read the app's DESIGN.md for the canvas note.", Some(&err));
                        }
                        String::new()
                    }
                    Err(_) => String::new(),
                }
            }
        }
    }

    /// Status note sentence, including the draft offer when due; `""` on failure or timeout.
    pub async fn status_sentence(&self, signal: Option<&CancellationToken>) -> String {
        self.sentence(true, signal).await
    }

    /// Status line without the draft offer, for `canvas_read`; `""` on failure or timeout.
    pub async fn canvas_read_line(&self, signal: Option<&CancellationToken>) -> String {
        self.sentence(false, signal).await
    }

    /// Settle this turn's offers, report written drafts, and place one Styles frame on delivered turns.
    pub async fn settle(&self, delivered: bool) {
        let (targets, keys) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            let targets: Vec<(String, String)> = st.drafted.drain(..).collect();
            let keys: Vec<String> = std::mem::take(&mut st.offered);
            (targets, keys)
        };

        if delivered {
            let resolved_ws = resolve_path_lexical(&self.workspace_root);
            for (target, app_root) in targets {
                let already_reported = self.state.lock().ok().is_some_and(|st| st.reported.contains(&target));
                if already_reported {
                    continue;
                }
                let mut file = resolved_ws.clone();
                for seg in target.split('/') {
                    file.push(seg);
                }
                let written =
                    tokio::task::spawn_blocking(move || std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()))
                        .await
                        .unwrap_or(false);
                if !written {
                    continue;
                }
                let should_place = {
                    let Ok(mut st) = self.state.lock() else { continue };
                    st.reported.insert(target);
                    if self.place_styles.is_some() && !st.placed {
                        st.placed = true;
                        true
                    } else {
                        false
                    }
                };
                if let Some(ref report) = self.report {
                    report("design_md_drafted", DesignMdDraftedEvent { source: "app" });
                }
                if should_place
                    && let Some(ref place) = self.place_styles
                    && let Err(err) = place(app_root).await
                    && let Some(ref log) = self.log
                {
                    log("Could not place a Styles frame for the drafted DESIGN.md.", Some(&err));
                }
            }
        }

        for key in keys {
            self.offers.settle(&key, delivered).await;
        }
    }
}

/// Drive a Vec of futures concurrently without needing the `futures` crate.
async fn futures_join_all<F, T>(futs: Vec<F>) -> Vec<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handles: Vec<tokio::task::JoinHandle<T>> = futs.into_iter().map(tokio::spawn).collect();
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(val) = handle.await {
            out.push(val);
        }
    }
    out
}

/// Create the per-turn `DESIGN.md` glue (`createDesignMdTurn`).
pub fn create_design_md_turn(deps: DesignMdTurnDeps) -> DesignMdTurn {
    let ws = deps.workspace_root.clone();
    let config = deps.config.unwrap_or_else(|| {
        let ws = ws.clone();
        Arc::new(move || {
            let ws = ws.clone();
            Box::pin(async move { tokio::task::spawn_blocking(move || read_canvas_config(&ws)).await.ok().flatten() })
        })
    });
    let state = Arc::new(Mutex::new(TurnState {
        drafted: IndexMap::new(),
        reported: HashSet::new(),
        placed: false,
        offered: Vec::new(),
    }));
    let state_for_tool = Arc::clone(&state);

    let tool = create_design_system_tool(DesignSystemToolDeps {
        workspace_root: deps.workspace_root.clone(),
        reader: Arc::clone(&deps.reader),
        app_roots: Some(Arc::clone(&deps.app_roots)),
        config: Some(Arc::clone(&config)),
        still_available: deps.still_available,
        draft_for: deps.draft_for,
        live_tokens: deps.live_tokens,
        on_draft: Some(Arc::new(move |notif: DraftedNotification| {
            if let Ok(mut st) = state_for_tool.lock() {
                st.drafted.entry(notif.target).or_insert(notif.app_root);
            }
        })),
    });

    DesignMdTurn {
        tool,
        workspace_root: deps.workspace_root,
        reader: deps.reader,
        offers: deps.offers,
        app_roots: deps.app_roots,
        config,
        offerable: deps.offerable,
        ask_offered: deps.ask_offered,
        report: deps.report,
        log: deps.log,
        place_styles: deps.place_styles,
        budget_ms: deps.budget_ms.unwrap_or(DESIGN_MD_SENTENCE_BUDGET_MS),
        state,
    }
}

/// Append a `design-mode` transcript system section when absent or when the latest copy differs.
///
/// Returns `(messages, changed)` where `changed == false` signals the prompt cache held untouched.
pub fn with_design_mode_section(messages: &[JsonValue], text: &str, now: u64) -> (Vec<JsonValue>, bool) {
    let mut latest: Option<&str> = None;
    for msg in messages {
        if msg.get("role").and_then(JsonValue::as_str) == Some("system")
            && let Some(sec) = msg
                .get("sections")
                .and_then(JsonValue::as_object)
                .and_then(|s| s.get(DESIGN_MODE_SECTION))
                .and_then(JsonValue::as_str)
        {
            latest = Some(sec);
        }
    }
    if latest == Some(text) {
        return (messages.to_vec(), false);
    }
    let mut out = messages.to_vec();
    let mut sections = JsonMap::new();
    sections.insert(DESIGN_MODE_SECTION.to_owned(), JsonValue::String(text.to_owned()));
    let mut sys = JsonMap::new();
    sys.insert("role".to_owned(), JsonValue::String("system".to_owned()));
    sys.insert("content".to_owned(), JsonValue::String(String::new()));
    sys.insert("sections".to_owned(), JsonValue::Object(sections));
    sys.insert("timestamp".to_owned(), JsonValue::from(now));
    out.push(JsonValue::Object(sys));
    (out, true)
}
