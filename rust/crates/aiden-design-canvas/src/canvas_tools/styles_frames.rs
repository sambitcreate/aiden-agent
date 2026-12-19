//! Placing Styles frames (one per app root on a page) and post-draft Styles placement
//! (`main/services/design-canvas/styles-frames.ts`).

use std::future::Future;
use std::sync::{Arc, Mutex};

use aiden_core::utf16_prefix;
use aiden_design_core::app_frame::is_app_root;
use aiden_design_core::canvas_summary::{CanvasView, canvas_view};
use aiden_design_core::chat_pages::with_lazy_claim;
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::design_app::DesignAppsSnapshot;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, StylesFrameBox, styles_frame_on,
};

use crate::canvas_tools::app_labels::design_app_label;
use crate::canvas_tools::runtime_support::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, ClaimWithRoomInput, DesignCanvasStoreError, DesignCanvasUpdated,
    DesignChatCanvases, DesignLiveChats, DesignTurnPages, claim_with_room, unchanged_update_err,
};

/// Optional explicit box override for [`place_styles_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StylesBoxOverride {
    /// Optional X coordinate.
    pub x: Option<f64>,
    /// Optional Y coordinate.
    pub y: Option<f64>,
    /// Optional width.
    pub w: Option<f64>,
    /// Optional height.
    pub h: Option<f64>,
}

/// Result of [`place_styles_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceStylesResult {
    /// Placed a new Styles frame.
    Placed {
        /// Newly assigned frame id.
        id: String,
        /// Page id.
        page_id: String,
    },
    /// Page already had a Styles frame for that app root.
    Already {
        /// Existing frame id.
        id: String,
        /// Page id.
        page_id: String,
    },
    /// Page or canvas is full.
    Full,
    /// Placement skipped because chat/design mode was unavailable.
    Unavailable,
}

/// Outcome of [`place_drafted_styles_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftedStylesOutcome {
    /// Placed a new Styles frame.
    Placed {
        /// Newly assigned frame id.
        id: String,
        /// Page id.
        page_id: String,
    },
    /// Page already had a Styles frame for that app root.
    Already {
        /// Existing frame id.
        id: String,
        /// Page id.
        page_id: String,
    },
    /// Skipped due to unavailability.
    SkippedUnavailable,
    /// Skipped because the page or canvas was full.
    SkippedFull,
}

/// Input for pure [`place_styles_frame`].
pub struct PlaceStylesInput<'a> {
    /// App root.
    pub app_root: &'a str,
    /// Frame title.
    pub title: &'a str,
    /// Target page id.
    pub page_id: &'a str,
    /// Author (`Person` or `Aiden`).
    pub created_by: DesignAuthor,
    /// Current canvas view.
    pub view: CanvasView,
    /// Optional explicit box overrides.
    pub box_override: Option<StylesBoxOverride>,
}

/// Pure placer for a 960 x 720 Styles frame (`placeStylesFrame`).
pub fn place_styles_frame(
    doc: &DesignCanvas,
    input: &PlaceStylesInput<'_>,
    mut new_id: impl FnMut() -> String,
) -> (DesignCanvas, PlaceStylesResult) {
    let page_id = if doc.pages.iter().any(|p| p.id == input.page_id) {
        input.page_id.to_owned()
    } else {
        doc.pages.first().map(|p| p.id.clone()).unwrap_or_else(|| "page-1".to_owned())
    };
    if let Some(existing) = styles_frame_on(doc, &page_id, input.app_root) {
        return (doc.clone(), PlaceStylesResult::Already { id: existing.id.clone(), page_id });
    }
    let ov = input.box_override.unwrap_or_default();
    let mut frame = DesignFrame::new("", DesignFrameKind::Styles, input.title, &page_id);
    frame.app_root = Some(input.app_root.to_owned());
    frame.w = ov.w.unwrap_or(StylesFrameBox::W);
    frame.h = ov.h.unwrap_or(StylesFrameBox::H);
    frame.created_by = input.created_by;
    let (x, y) = match (ov.x, ov.y) {
        (Some(x), Some(y)) => (Some(x), Some(y)),
        _ => (None, None),
    };
    let view_box =
        DesignBox { x: input.view.x as f64, y: input.view.y as f64, w: input.view.w as f64, h: input.view.h as f64 };
    match place_frame(doc, PlaceFrameInput { frame, x, y }, view_box, &mut new_id) {
        PlaceFrameResult::Placed { doc: next, id } => (next, PlaceStylesResult::Placed { id, page_id }),
        PlaceFrameResult::Limit => (doc.clone(), PlaceStylesResult::Full),
    }
}

/// Focus request emitted by [`place_drafted_styles_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftedStylesFocus {
    /// Page id.
    pub page_id: String,
    /// Frame ids to focus.
    pub frame_ids: Vec<String>,
}

/// Places a Styles frame after `design_system draft`, waiting on any pending entry and re-checking
/// `should_save` right before writing (`placeDraftedStylesFrame`).
#[expect(clippy::too_many_arguments, reason = "explicit DI seams mirror TS placeDraftedStylesFrame input")]
pub async fn place_drafted_styles_frame<Snap, SnapFut, Save, SaveFut, Pend, PendFut>(
    chat_id: &str,
    workspace_id: &str,
    app_root: &str,
    store: &Arc<DesignChatCanvases>,
    pages: &DesignTurnPages,
    snapshot: Snap,
    should_save: Save,
    pending_entry: Option<Pend>,
    broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    focus: &(dyn Fn(DraftedStylesFocus) + Send + Sync),
    new_id: &(dyn Fn() -> String + Send + Sync),
    is_live: Option<DesignLiveChats>,
) -> DraftedStylesOutcome
where
    Snap: Fn(&str) -> SnapFut,
    SnapFut: Future<Output = DesignAppsSnapshot>,
    Save: Fn() -> SaveFut + Send + Sync + 'static,
    SaveFut: Future<Output = bool> + Send + 'static,
    Pend: FnOnce() -> PendFut,
    PendFut: Future<Output = ()>,
{
    if !is_app_root(app_root) {
        return DraftedStylesOutcome::SkippedUnavailable;
    }
    let should_save = Arc::new(should_save);
    let check_here =
        |store: Arc<DesignChatCanvases>, cid: String, ws: String, ss: Arc<Save>| -> BoxFuture<'static, bool> {
            Box::pin(async move {
                store.workspace_id_of(&cid).await.ok().flatten().as_deref() == Some(ws.as_str()) && ss().await
            })
        };

    if let Some(pend) = pending_entry {
        pend().await;
    }
    if !check_here(Arc::clone(store), chat_id.to_owned(), workspace_id.to_owned(), Arc::clone(&should_save)).await {
        return DraftedStylesOutcome::SkippedUnavailable;
    }

    let snap = snapshot(workspace_id).await;
    let label = design_app_label(&snap, app_root);
    let title = utf16_prefix(&label, DesignCanvasLimits::TITLE_CHARS).to_owned();
    let Ok(view_of) = pages.resolver(workspace_id).await else {
        return DraftedStylesOutcome::SkippedUnavailable;
    };

    let result_slot: Arc<Mutex<PlaceStylesResult>> = Arc::new(Mutex::new(PlaceStylesResult::Unavailable));
    let landed_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let res_c = Arc::clone(&result_slot);
    let landed_c = Arc::clone(&landed_slot);
    let chat_c = chat_id.to_owned();
    let app_root_c = app_root.to_owned();
    let title_c = title.clone();

    let res_bw = Arc::clone(&result_slot);
    let store_bw = Arc::clone(store);
    let cid_bw = chat_id.to_owned();
    let ws_bw = workspace_id.to_owned();
    let ss_bw = Arc::clone(&should_save);
    let before_write: BeforeWriteHook<'static> = Box::new(move || {
        Box::pin(async move {
            let ok = store_bw.workspace_id_of(&cid_bw).await.ok().flatten().as_deref() == Some(ws_bw.as_str())
                && ss_bw().await;
            if ok {
                Ok(())
            } else {
                *res_bw.lock().unwrap_or_else(|e| e.into_inner()) = PlaceStylesResult::Unavailable;
                Err(unchanged_update_err())
            }
        }) as BoxFuture<'static, Result<(), DesignCanvasStoreError>>
    });

    let update_res = store
        .update_try(
            chat_id,
            move |doc| {
                let view = view_of.resolve(&doc);
                let cv = canvas_view(&doc, Some(&view), None, None);
                let (next_doc, placed_res) = place_styles_frame(
                    &doc,
                    &PlaceStylesInput {
                        app_root: &app_root_c,
                        title: &title_c,
                        page_id: &view.page_id,
                        created_by: DesignAuthor::Aiden,
                        view: cv,
                        box_override: None,
                    },
                    new_id,
                );
                *res_c.lock().unwrap_or_else(|e| e.into_inner()) = placed_res.clone();
                *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = None;
                match placed_res {
                    PlaceStylesResult::Placed { page_id, .. } => {
                        *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(page_id.clone());
                        Ok(with_lazy_claim(&next_doc, &chat_c, &page_id, None))
                    }
                    _ => Err(unchanged_update_err()),
                }
            },
            ChatUpdateOptions {
                workspace_id: Some(workspace_id.to_owned()),
                before_write: Some(before_write),
                by_person: false,
            },
        )
        .await;

    if let Ok(read) = update_res {
        broadcast(DesignCanvasUpdated {
            workspace_id: workspace_id.to_owned(),
            chat_id: chat_id.to_owned(),
            revision: read.doc.revision,
            aiden_turn: None,
            step: None,
        });
        let landed = landed_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let store_own = Arc::clone(store);
        let cid_own = chat_id.to_owned();
        let ws_own = workspace_id.to_owned();
        let ss_own = Arc::clone(&should_save);
        let still_owned: Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync> = Arc::new(move || {
            let store_i = Arc::clone(&store_own);
            let cid_i = cid_own.clone();
            let ws_i = ws_own.clone();
            let ss_i = Arc::clone(&ss_own);
            Box::pin(async move {
                store_i.workspace_id_of(&cid_i).await.ok().flatten().as_deref() == Some(ws_i.as_str()) && ss_i().await
            })
        });
        claim_with_room(ClaimWithRoomInput {
            chat_id,
            workspace_id,
            page_id: landed.as_deref(),
            saved: &read.doc,
            store,
            is_live,
            broadcast,
            still_owned: Some(still_owned),
        })
        .await;
    }

    let outcome = result_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match outcome {
        PlaceStylesResult::Full => DraftedStylesOutcome::SkippedFull,
        PlaceStylesResult::Unavailable => DraftedStylesOutcome::SkippedUnavailable,
        PlaceStylesResult::Placed { id, page_id } => {
            if check_here(Arc::clone(store), chat_id.to_owned(), workspace_id.to_owned(), Arc::clone(&should_save))
                .await
            {
                focus(DraftedStylesFocus { page_id: page_id.clone(), frame_ids: vec![id.clone()] });
            }
            DraftedStylesOutcome::Placed { id, page_id }
        }
        PlaceStylesResult::Already { id, page_id } => {
            if check_here(Arc::clone(store), chat_id.to_owned(), workspace_id.to_owned(), Arc::clone(&should_save))
                .await
            {
                focus(DraftedStylesFocus { page_id: page_id.clone(), frame_ids: vec![id.clone()] });
            }
            DraftedStylesOutcome::Already { id, page_id }
        }
    }
}
