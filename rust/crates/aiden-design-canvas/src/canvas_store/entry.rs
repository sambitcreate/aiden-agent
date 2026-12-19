//! Design-mode entry orchestration (`main/services/design-canvas/entry.ts`).
//!
//! Claims the entering chat's canvas page, places its newest 12 written app routes (or a single
//! app's `/` fallback when empty), focuses the canvas, reports added app frames, and follows any
//! title update that landed while entry ran.
//!
//! Implements [`aiden_chats::application::design::DesignPagesOnEntry`] directly on
//! [`DesignEntryService`].

use std::path::PathBuf;
use std::sync::Arc;

use aiden_chats::application::AppResult;
pub use aiden_chats::application::design::DesignPagesOnEntry;
use aiden_design_core::design_app::{DesignAppsSnapshot, DesignAppsTarget};
use aiden_json::{Object, Value};

use crate::canvas_store::canvas_config::CanvasConfig;
use crate::canvas_store::carry::{BroadcastCanvasUpdateFn, NewIdFn};
use crate::canvas_store::liveness::DesignLiveChats;
use crate::canvas_store::store::{BoxFuture, DesignChatCanvases, block_on_sync};
use crate::canvas_store::title_follow::DesignTitleFollowService;
use crate::canvas_store::views::{DesignCanvasViews, DesignTurnPagesOptions, design_turn_pages};
use crate::canvas_store::written_pages::{
    EARLIER_PAGES_LIMIT, PendingEntries, PlaceWrittenEntryOptions, PlaceWrittenPagesInput, RecentWrittenPages,
    WrittenAppRoute, is_design_html_path, pages_written_in_chat, place_written_pages_on_canvas, written_app_route,
    written_route_data, written_route_pattern,
};

/// Chat fields read by design-mode entry.
#[derive(Debug, Clone)]
pub struct EnteringChat {
    /// Chat id.
    pub id: String,
    /// Chat title.
    pub title: String,
    /// Saved chat messages (with optional `timeline.steps`).
    pub messages: Vec<Value>,
}

/// Focus request emitted after entry places frames or claims a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignFocusRequest {
    /// Chat whose canvas should focus.
    pub chat_id: String,
    /// Target page id.
    pub page_id: String,
    /// Frame ids to fit on screen.
    pub frame_ids: Vec<String>,
    /// Focus id assigned by `DesignCanvasViews::show_page`.
    pub focus_id: Option<u64>,
}

/// Live-app dependencies used during entry (absent when `AIDEN_DESIGN_LIVE=0`).
pub struct DesignEntryLiveDeps {
    /// Reads the workspace's live apps snapshot.
    pub snapshot: Arc<dyn Fn(String) -> BoxFuture<'static, Result<DesignAppsSnapshot, String>> + Send + Sync>,
    /// Reads `.aiden/canvas.json` for `workspace_root`.
    pub read_config: Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Option<CanvasConfig>> + Send + Sync>,
    /// Telemetry hook called with each placed app frame's viewport width (S88).
    pub on_app_frame_added: Arc<dyn Fn(i64) + Send + Sync>,
}

/// Title-follow callback abstraction for [`DesignEntryDeps`].
pub trait EntryTitleFollower: Send + Sync {
    /// Re-syncs any `namedFor` pages for `chat_id` after entry finishes.
    fn follow<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, ()>;
}

impl EntryTitleFollower for DesignTitleFollowService {
    fn follow<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(DesignTitleFollowService::follow(self, chat_id))
    }
}

/// Dependencies for [`DesignEntryService`].
pub struct DesignEntryDeps {
    /// Chat-scoped workspace canvas store.
    pub store: Arc<DesignChatCanvases>,
    /// Workspace canvas views registry.
    pub views: DesignCanvasViews,
    /// In-run written files tracker.
    pub recent: RecentWrittenPages,
    /// Pending-entries barrier shared with turn writes.
    pub pending: PendingEntries,
    /// Title follower run after entry finishes.
    pub title_follow: Arc<dyn EntryTitleFollower>,
    /// Liveness checker for chats on the workspace canvas.
    pub is_live: DesignLiveChats,
    /// Fence checked on the workspace chain before writing (`false` once design mode turns off).
    pub design_mode_on: Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>,
    /// Broadcast callback.
    pub broadcast: BroadcastCanvasUpdateFn,
    /// Focus callback telling the canvas to show the chat's page and fit placed frames.
    pub focus: Arc<dyn Fn(DesignFocusRequest) + Send + Sync>,
    /// ID generator.
    pub new_id: NewIdFn,
    /// Optional live-app snapshot/config hooks (omit when `AIDEN_DESIGN_LIVE=0`).
    pub live: Option<DesignEntryLiveDeps>,
}

/// Real implementation of `createDesignEntry` + [`aiden_chats::application::design::DesignPagesOnEntry`].
pub struct DesignEntryService {
    deps: Arc<DesignEntryDeps>,
    runtime: Option<tokio::runtime::Handle>,
}

impl DesignEntryService {
    /// Creates a new design-mode entry service.
    pub fn new(deps: DesignEntryDeps) -> Self {
        let runtime = deps.views.runtime_handle().or_else(|| tokio::runtime::Handle::try_current().ok());
        Self { deps: Arc::new(deps), runtime }
    }

    /// Attaches a long-lived Tokio runtime handle for the synchronous [`DesignPagesOnEntry`] bridge.
    pub fn with_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.runtime = Some(handle);
        self
    }

    /// Runs design-mode entry for `chat` in `workspace_root`, tracked in `PendingEntries`.
    pub async fn enter(&self, chat: EnteringChat, workspace_root: &str) -> Result<(), String> {
        let chat_id = chat.id.clone();
        let root_owned = workspace_root.to_owned();
        let deps = Arc::clone(&self.deps);
        self.deps
            .pending
            .track(&chat_id, async move {
                let (routes, fallback_route, workspace_id) = collect_written(&deps, &chat, &root_owned).await;
                let views_for_other = deps.views.clone();
                let chat_for_other = chat.id.clone();
                let dm_on = Arc::clone(&deps.design_mode_on);
                let chat_for_dm = chat.id.clone();
                let outcome = place_written_pages_on_canvas(PlaceWrittenPagesInput {
                    chat_id: chat.id.clone(),
                    store: Arc::clone(&deps.store),
                    pages: design_turn_pages(DesignTurnPagesOptions {
                        views: Some(deps.views.clone()),
                        chat_id: chat.id.clone(),
                        message: None,
                        prefer_kept_view: false,
                    }),
                    broadcast: Arc::clone(&deps.broadcast),
                    new_id: Arc::clone(&deps.new_id),
                    entry: Some(PlaceWrittenEntryOptions {
                        page_name: chat.title.clone(),
                        other_views: Arc::new(move |ws_id| {
                            let views = views_for_other.clone();
                            let except = chat_for_other.clone();
                            Box::pin(async move { views.page_ids_of(&ws_id, &except).await })
                        }),
                        is_live: Arc::clone(&deps.is_live),
                    }),
                    should_save: Some(Arc::new(move || dm_on(chat_for_dm.clone()))),
                    pending_entry: None,
                    is_live: None,
                    routes,
                    fallback_route,
                    workspace_id,
                })
                .await
                .map_err(|e| e.to_string())?;

                if let Some(page_id) = outcome.page_id
                    && (!outcome.frame_ids.is_empty() || outcome.focus_id.is_some())
                {
                    (deps.focus)(DesignFocusRequest {
                        chat_id: chat.id.clone(),
                        page_id,
                        frame_ids: outcome.frame_ids,
                        focus_id: outcome.focus_id,
                    });
                }
                if let Some(ref live) = deps.live {
                    for width in outcome.added {
                        let cb = Arc::clone(&live.on_app_frame_added);
                        drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                            cb(width);
                        })));
                    }
                }
                deps.title_follow.follow(&chat.id).await;
                Ok(())
            })
            .await
    }
}

async fn collect_written(
    deps: &DesignEntryDeps,
    chat: &EnteringChat,
    workspace_root: &str,
) -> (Vec<WrittenAppRoute>, Option<WrittenAppRoute>, Option<String>) {
    let Some(ref live) = deps.live else {
        return (Vec::new(), None, None);
    };
    let Ok(Some(workspace_id)) = deps.store.workspace_id_of(&chat.id).await else {
        return (Vec::new(), None, None);
    };
    let (snapshot_res, config) =
        tokio::join!((live.snapshot)(workspace_id.clone()), (live.read_config)(PathBuf::from(workspace_root)),);
    let snapshot = snapshot_res.ok();
    let data = written_route_data(snapshot.as_ref(), config.as_ref());
    let saved = pages_written_in_chat(&chat.messages, |rel| written_route_pattern(rel, &data).is_some());
    let timeline: Vec<String> =
        deps.recent.merged(&chat.id, &saved).into_iter().filter(|rel| !is_design_html_path(rel)).collect();

    let mut routes: Vec<WrittenAppRoute> = Vec::new();
    for rel in timeline.iter().rev() {
        if routes.len() >= EARLIER_PAGES_LIMIT {
            break;
        }
        if let Some(route) = written_app_route(rel, &data)
            && !routes.iter().any(|r| r.app_root == route.app_root && r.route == route.route)
        {
            routes.insert(0, route);
        }
    }

    let single = snapshot.as_ref().and_then(|snap| {
        if snap.target != DesignAppsTarget::Single {
            return None;
        }
        if snap.candidates.len() == 1 {
            Some(snap.candidates[0].app_root.clone())
        } else if snap.apps.len() == 1 {
            Some(snap.apps[0].app_root.clone())
        } else {
            None
        }
    });
    let fallback = if timeline.is_empty() { single.map(|app_root| WrittenAppRoute::new(app_root, "/")) } else { None };
    (routes, fallback, Some(workspace_id))
}

impl DesignPagesOnEntry for DesignEntryService {
    fn on_entry(&self, chat: &Object, workspace_root: &str) -> AppResult<()> {
        let id = chat
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Missing chat id for design-mode entry.".to_owned())?
            .to_owned();
        let title = chat.get("title").and_then(Value::as_str).unwrap_or("New chat").to_owned();
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let entering = EnteringChat { id, title, messages };
        block_on_sync(self.runtime.as_ref(), self.enter(entering, workspace_root))?
    }
}

/// Factory mirroring `createDesignEntry(deps)`.
pub fn create_design_entry(deps: DesignEntryDeps) -> DesignEntryService {
    DesignEntryService::new(deps)
}
