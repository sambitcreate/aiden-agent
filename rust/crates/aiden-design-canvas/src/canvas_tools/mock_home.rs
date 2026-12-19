//! Placing a newly scaffolded design app's `/` home page on the canvas
//! (`main/services/design-canvas/mock-home.ts`).

use std::future::Future;
use std::sync::Arc;

use aiden_design_core::schema::DesignFrameKind;

use crate::canvas_tools::runtime_support::{
    BoxFuture, DesignCanvasUpdated, DesignChatCanvases, DesignLiveChats, DesignTurnPages, PlaceWrittenPagesInput,
    WrittenAppRoute, place_written_pages_on_canvas,
};

/// Home route placed for a newly scaffolded design app.
pub const MOCK_HOME_ROUTE: &str = "/";

/// Focus request emitted by [`place_mock_home`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockHomeFocusRequest {
    /// Chat id.
    pub chat_id: String,
    /// Page id.
    pub page_id: String,
    /// Frame ids to focus.
    pub frame_ids: Vec<String>,
    /// Optional focus sequence number.
    pub focus_id: Option<u64>,
}

/// Outcome of [`place_mock_home`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockHomeOutcome {
    /// Placed a new `/` app frame.
    Placed,
    /// Focused an existing `/` app frame on that page.
    Already,
    /// Chat left design mode, moved workspace, or canvas was full.
    Refused,
}

/// Input parameters for [`place_mock_home`].
pub struct MockHomeInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Workspace id.
    pub workspace_id: &'a str,
    /// App root (e.g. `"design-app"`).
    pub app_root: &'a str,
    /// Turn page resolver.
    pub pages: &'a DesignTurnPages,
}

/// Places the design app's `/` frame (`Placed`), focuses an existing one (`Already`), or does
/// nothing (`Refused`).
#[expect(clippy::too_many_arguments, reason = "explicit DI seams mirror TS placeMockHome")]
pub async fn place_mock_home<DM, DMFut>(
    input: &MockHomeInput<'_>,
    store: &Arc<DesignChatCanvases>,
    in_design_mode: DM,
    broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    new_id: Arc<dyn Fn() -> String + Send + Sync>,
    focus: &(dyn Fn(MockHomeFocusRequest) + Send + Sync),
    on_app_frame_added: &(dyn Fn(i64) + Send + Sync),
    is_live: Option<DesignLiveChats>,
) -> MockHomeOutcome
where
    DM: Fn(&str) -> DMFut + Send + Sync + 'static,
    DMFut: Future<Output = bool> + Send + 'static,
{
    let in_design_mode = Arc::new(in_design_mode);
    let still_here = || {
        let store_c = Arc::clone(store);
        let dm_c = Arc::clone(&in_design_mode);
        let cid = input.chat_id.to_owned();
        let ws = input.workspace_id.to_owned();
        async move { store_c.workspace_id_of(&cid).await.ok().flatten().as_deref() == Some(ws.as_str()) && dm_c(&cid).await }
    };
    if !still_here().await {
        return MockHomeOutcome::Refused;
    }
    let Ok(read) = store.get(input.chat_id, Some(input.workspace_id)).await else {
        return MockHomeOutcome::Refused;
    };
    let Ok(view) = input.pages.view(&read.doc, input.workspace_id).await else {
        return MockHomeOutcome::Refused;
    };
    if let Some(existing) = read.doc.frames.iter().find(|f| {
        f.kind == DesignFrameKind::App
            && f.page_id == view.page_id
            && f.app_root.as_deref().unwrap_or(".") == input.app_root
            && f.route.as_deref().unwrap_or(MOCK_HOME_ROUTE) == MOCK_HOME_ROUTE
    }) {
        let store_own = Arc::clone(store);
        let dm_own = Arc::clone(&in_design_mode);
        let cid_own = input.chat_id.to_owned();
        let ws_own = input.workspace_id.to_owned();
        let focus_id = input
            .pages
            .show(
                input.workspace_id,
                &view.page_id,
                Some(Box::new(move || {
                    Box::pin(async move {
                        store_own.workspace_id_of(&cid_own).await.ok().flatten().as_deref() == Some(ws_own.as_str())
                            && dm_own(&cid_own).await
                    }) as BoxFuture<'static, bool>
                })),
            )
            .await
            .ok()
            .flatten();
        if !still_here().await {
            return MockHomeOutcome::Refused;
        }
        focus(MockHomeFocusRequest {
            chat_id: input.chat_id.to_owned(),
            page_id: view.page_id,
            frame_ids: vec![existing.id.clone()],
            focus_id,
        });
        return MockHomeOutcome::Already;
    }

    let chat_id_owned = input.chat_id.to_owned();
    let ws_owned = input.workspace_id.to_owned();
    let store_owned = Arc::clone(store);
    let dm_owned = Arc::clone(&in_design_mode);
    let should_save: Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync> = Arc::new(move || {
        let cid = chat_id_owned.clone();
        let ws = ws_owned.clone();
        let st = Arc::clone(&store_owned);
        let dm = Arc::clone(&dm_owned);
        Box::pin(async move {
            st.workspace_id_of(&cid).await.ok().flatten().as_deref() == Some(ws.as_str()) && dm(&cid).await
        })
    });

    let Ok(placed) = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: input.chat_id.to_owned(),
        store: Arc::clone(store),
        pages: input.pages.clone(),
        broadcast,
        new_id,
        pending_entry: None,
        entry: None,
        should_save: Some(should_save),
        is_live,
        routes: vec![WrittenAppRoute {
            app_root: input.app_root.to_owned(),
            route: MOCK_HOME_ROUTE.to_owned(),
            even_if_removed: true,
        }],
        fallback_route: None,
        workspace_id: Some(input.workspace_id.to_owned()),
    })
    .await
    else {
        return MockHomeOutcome::Refused;
    };

    if placed.added.is_empty() {
        return MockHomeOutcome::Refused;
    }
    if !placed.frame_ids.is_empty()
        && let Some(page_id) = placed.page_id
    {
        focus(MockHomeFocusRequest {
            chat_id: input.chat_id.to_owned(),
            page_id,
            frame_ids: placed.frame_ids,
            focus_id: placed.focus_id,
        });
    }
    for width in placed.added {
        on_app_frame_added(width);
    }
    MockHomeOutcome::Placed
}
