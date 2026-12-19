//! Running app / component board origin lookup (`main/services/design-canvas/app-frames/running-app-origin.ts`).

use std::sync::Arc;

use aiden_design_core::design_app::{DesignAppPhase, DesignAppsSnapshot};

use crate::app_frames::support::{BoxFuture, DesignBoardSnapshot};

/// Checks whether `origin` matches `^http://(?:127\.0\.0\.1|\[::1\]):[0-9]{1,5}$`.
pub fn is_loopback_app_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    let port_str = if let Some(after) = rest.strip_prefix("127.0.0.1:") {
        after
    } else if let Some(after) = rest.strip_prefix("[::1]:") {
        after
    } else {
        return false;
    };
    !port_str.is_empty() && port_str.len() <= 5 && port_str.bytes().all(|b| b.is_ascii_digit())
}

/// Owner metadata for a running app server origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOriginOwner {
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
}

/// Server kind tag for board origins (`"board"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardServerTag {
    /// Component board server.
    Board,
}

/// Owner metadata for a running component board origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardOriginOwner {
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Must be `BoardServerTag::Board`.
    pub server: BoardServerTag,
}

/// App server snapshot + exact-origin ownership lookup.
pub trait RunningAppProvider: Send + Sync {
    /// Current apps snapshot for `workspace_id`.
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignAppsSnapshot>;
    /// Exact-address owner lookup; `None` while a holder is lost.
    fn app_for_origin(&self, origin: &str) -> Option<AppOriginOwner>;
}

/// Component board snapshot + exact-origin ownership lookup.
pub trait RunningBoardProvider: Send + Sync {
    /// Current board snapshot for `workspace_id`.
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, DesignBoardSnapshot>;
    /// Kind-strict board server lookup.
    fn board_for_origin(&self, origin: &str) -> Option<BoardOriginOwner>;
}

/// Combined app and optional board server lookups.
#[derive(Clone)]
pub struct RunningAppServers {
    /// App servers lookup.
    pub apps: Arc<dyn RunningAppProvider>,
    /// Optional component board servers lookup.
    pub boards: Option<Arc<dyn RunningBoardProvider>>,
}

/// The app's origin when that app root is running in the workspace and main ties the origin back to it.
pub async fn running_app_origin(live: &RunningAppServers, workspace_id: &str, app_root: &str) -> Option<String> {
    let snapshot = live.apps.snapshot(workspace_id).await;
    let running = snapshot.apps.iter().find(|app| {
        app.workspace_id == workspace_id
            && app.app_root == app_root
            && app.phase == DesignAppPhase::Running
            && app.origin.is_some()
    });
    let origin = running.and_then(|app| app.origin.as_deref())?;
    if !is_loopback_app_origin(origin) {
        return None;
    }
    let owner = live.apps.app_for_origin(origin)?;
    if owner.workspace_id == workspace_id && owner.app_root == app_root { Some(origin.to_owned()) } else { None }
}

/// The component board's origin when that app root's board is running in the workspace and main ties it back.
pub async fn running_board_origin(
    boards: Option<&Arc<dyn RunningBoardProvider>>,
    workspace_id: &str,
    app_root: &str,
) -> Option<String> {
    let boards = boards?;
    let snapshot = boards.snapshot(workspace_id).await;
    let running = snapshot.boards.iter().find(|board| {
        board.workspace_id == workspace_id
            && board.app_root == app_root
            && board.phase == DesignAppPhase::Running
            && board.origin.is_some()
    });
    let origin = running.and_then(|board| board.origin.as_deref())?;
    if !is_loopback_app_origin(origin) {
        return None;
    }
    let owner = boards.board_for_origin(origin)?;
    if owner.server == BoardServerTag::Board && owner.workspace_id == workspace_id && owner.app_root == app_root {
        Some(origin.to_owned())
    } else {
        None
    }
}
