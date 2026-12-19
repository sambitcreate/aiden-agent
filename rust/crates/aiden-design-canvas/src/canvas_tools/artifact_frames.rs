//! Placing rendered artifacts and generated images on the design canvas
//! (`main/services/design-canvas/artifact-frames.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::utf16_prefix;
use aiden_design_core::canvas_summary::canvas_view;
use aiden_design_core::chat_pages::{landed_page_id, with_lazy_claim};
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind};
use aiden_design_core::view::DesignChatView;

use crate::canvas_tools::runtime_support::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, ClaimWithRoomInput, DesignCanvasUpdated, DesignChatCanvases,
    DesignLiveChats, DesignTurnPages, claim_with_room, is_unchanged_update_err, unchanged_update_err,
};

/// Default artifact frame width (`ARTIFACT_FRAME_BOX.w`).
pub const ARTIFACT_FRAME_WIDTH: f64 = 640.0;
/// Default artifact frame height (`ARTIFACT_FRAME_BOX.h`).
pub const ARTIFACT_FRAME_HEIGHT: f64 = 480.0;
/// Longest side of a generated image frame when it first lands (`IMAGE_FRAME_LONG_SIDE`).
pub const IMAGE_FRAME_LONG_SIDE: f64 = 480.0;

/// Async callback settling once any in-flight design-mode entry for this chat has claimed its page.
pub type PendingEntryFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// One rendered artifact to place on the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasArtifact {
    /// Artifact media id.
    pub media_id: String,
    /// Display title.
    pub title: String,
}

/// One generated workspace image to place on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasImage {
    /// Workspace-relative image path.
    pub path: String,
    /// Intrinsic pixel width.
    pub width: f64,
    /// Intrinsic pixel height.
    pub height: f64,
}

/// Result of [`place_artifact_frames`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceArtifactFramesResult {
    /// Resulting canvas document.
    pub doc: DesignCanvas,
    /// Whether any frame was added or updated.
    pub changed: bool,
}

/// Pure rule placing one turn's rendered artifacts on `view.page_id` (`placeArtifactFrames`).
pub fn place_artifact_frames(
    doc: &DesignCanvas,
    artifacts: &[CanvasArtifact],
    mut new_id: impl FnMut() -> String,
    chat_id: &str,
    view: &DesignChatView,
) -> PlaceArtifactFramesResult {
    let mut next = doc.clone();
    let mut changed = false;
    let mut filled: HashSet<String> = HashSet::new();

    for artifact in artifacts {
        if next
            .frames
            .iter()
            .any(|f| f.kind == DesignFrameKind::Artifact && f.media_id.as_deref() == Some(artifact.media_id.as_str()))
        {
            continue;
        }
        let trimmed = utf16_prefix(artifact.title.trim(), DesignCanvasLimits::TITLE_CHARS).to_owned();
        let title = if trimmed.is_empty() { "Visual".to_owned() } else { trimmed };

        let mut same_title: Option<usize> = None;
        for (index, frame) in next.frames.iter().enumerate() {
            if frame.kind == DesignFrameKind::Artifact
                && frame.created_by == DesignAuthor::Aiden
                && frame.title == title
                && frame.locked != Some(true)
                && frame.chat_id.as_deref() == Some(chat_id)
                && frame.page_id == view.page_id
                && !filled.contains(&frame.id)
            {
                same_title = Some(index);
            }
        }
        if let Some(idx) = same_title {
            let id = next.frames[idx].id.clone();
            next.frames[idx].media_id = Some(artifact.media_id.clone());
            filled.insert(id);
            changed = true;
            continue;
        }

        let mut frame = DesignFrame::new("", DesignFrameKind::Artifact, &title, &view.page_id);
        frame.media_id = Some(artifact.media_id.clone());
        frame.chat_id = Some(chat_id.to_owned());
        frame.created_by = DesignAuthor::Aiden;
        frame.w = ARTIFACT_FRAME_WIDTH;
        frame.h = ARTIFACT_FRAME_HEIGHT;
        let cv = canvas_view(&next, Some(view), None, None);
        let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
        match place_frame(&next, PlaceFrameInput { frame, x: None, y: None }, view_box, &mut new_id) {
            PlaceFrameResult::Placed { doc: updated, id } => {
                next = updated;
                filled.insert(id);
                changed = true;
            }
            PlaceFrameResult::Limit => break,
        }
    }
    PlaceArtifactFramesResult { doc: next, changed }
}

/// Place artifacts on the chat's stored workspace canvas (`placeArtifactsOnCanvas`).
#[expect(clippy::too_many_arguments, reason = "mirrors TS placeArtifactsOnCanvas DI seams")]
pub async fn place_artifacts_on_canvas(
    chat_id: &str,
    store: &Arc<DesignChatCanvases>,
    pages: &DesignTurnPages,
    artifacts: &[CanvasArtifact],
    pending_entry: Option<&PendingEntryFn>,
    broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    new_id: &(dyn Fn() -> String + Send + Sync),
    is_live: Option<DesignLiveChats>,
) -> Result<bool, String> {
    if artifacts.is_empty() {
        return Ok(false);
    }
    if let Some(wait) = pending_entry {
        wait().await;
    }
    let workspace_id = store
        .workspace_id_of(chat_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "This chat is no longer available.".to_owned())?;
    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;
    let landed_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let landed_c = Arc::clone(&landed_slot);
    let chat_c = chat_id.to_owned();
    let arts = artifacts.to_vec();

    let res = store
        .update_try(
            chat_id,
            move |doc| {
                let view = view_of.resolve(&doc);
                let placed = place_artifact_frames(&doc, &arts, new_id, &chat_c, &view);
                if !placed.changed {
                    return Err(unchanged_update_err());
                }
                let landed = landed_page_id(&doc, &placed.doc, &view.page_id);
                *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(landed.clone());
                Ok(with_lazy_claim(&placed.doc, &chat_c, &landed, None))
            },
            ChatUpdateOptions { workspace_id: Some(workspace_id.clone()), before_write: None, by_person: false },
        )
        .await;

    match res {
        Ok(read) => {
            broadcast(DesignCanvasUpdated {
                workspace_id: workspace_id.clone(),
                chat_id: chat_id.to_owned(),
                revision: read.doc.revision,
                aiden_turn: None,
                step: None,
            });
            let landed = landed_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            claim_with_room(ClaimWithRoomInput {
                chat_id,
                workspace_id: &workspace_id,
                page_id: landed.as_deref(),
                saved: &read.doc,
                store,
                is_live,
                broadcast,
                still_owned: None,
            })
            .await;
            Ok(true)
        }
        Err(err) if is_unchanged_update_err(&err) => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}

/// Result of [`place_image_frames`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceImageFramesResult {
    /// Resulting canvas document.
    pub doc: DesignCanvas,
    /// Whether any image frame was added.
    pub changed: bool,
    /// Frame ids showing each requested image (existing or new).
    pub frame_ids: Vec<String>,
}

/// Pure rule placing generated workspace images on `view.page_id` (`placeImageFrames`).
pub fn place_image_frames(
    doc: &DesignCanvas,
    images: &[CanvasImage],
    mut new_id: impl FnMut() -> String,
    view: &DesignChatView,
) -> PlaceImageFramesResult {
    let mut next = doc.clone();
    let mut changed = false;
    let mut frame_ids = Vec::new();

    for image in images {
        if let Some(shown) = next.frames.iter().find(|f| {
            f.kind == DesignFrameKind::Image
                && f.path.as_deref() == Some(image.path.as_str())
                && f.page_id == view.page_id
        }) {
            frame_ids.push(shown.id.clone());
            continue;
        }
        let scale = IMAGE_FRAME_LONG_SIDE / image.width.max(image.height).max(1.0);
        let name = image.path.rsplit('/').next().unwrap_or(&image.path);
        let trimmed = utf16_prefix(name, DesignCanvasLimits::TITLE_CHARS).to_owned();
        let title = if trimmed.is_empty() { "Image".to_owned() } else { trimmed };

        let mut frame = DesignFrame::new("", DesignFrameKind::Image, &title, &view.page_id);
        frame.path = Some(image.path.clone());
        frame.created_by = DesignAuthor::Aiden;
        frame.w = (image.width * scale).max(1.0);
        frame.h = (image.height * scale).max(1.0);
        let cv = canvas_view(&next, Some(view), None, None);
        let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
        match place_frame(&next, PlaceFrameInput { frame, x: None, y: None }, view_box, &mut new_id) {
            PlaceFrameResult::Placed { doc: updated, id } => {
                next = updated;
                frame_ids.push(id);
                changed = true;
            }
            PlaceFrameResult::Limit => break,
        }
    }
    PlaceImageFramesResult { doc: next, changed, frame_ids }
}

/// Result of [`place_images_on_canvas`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedImagesOutcome {
    /// Frame ids showing the images.
    pub frame_ids: Vec<String>,
    /// Page id where the images live.
    pub page_id: String,
}

/// Place generated images on the chat's stored workspace canvas (`placeImagesOnCanvas`).
#[expect(clippy::too_many_arguments, reason = "mirrors TS placeImagesOnCanvas DI seams")]
pub async fn place_images_on_canvas<S, SFut>(
    chat_id: &str,
    store: &Arc<DesignChatCanvases>,
    pages: &DesignTurnPages,
    images: &[CanvasImage],
    pending_entry: Option<&PendingEntryFn>,
    should_save: Option<S>,
    broadcast: Arc<dyn Fn(DesignCanvasUpdated) + Send + Sync>,
    new_id: &(dyn Fn() -> String + Send + Sync),
    is_live: Option<DesignLiveChats>,
) -> Result<Option<PlacedImagesOutcome>, String>
where
    S: Fn() -> SFut + Send + Sync + 'static,
    SFut: Future<Output = bool> + Send + 'static,
{
    if let Some(wait) = pending_entry {
        wait().await;
    }
    let workspace_id = store
        .workspace_id_of(chat_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "This chat is no longer available.".to_owned())?;
    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;
    let frame_ids_slot: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let page_id_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let landed_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let refused = Arc::new(AtomicBool::new(false));

    let fids_c = Arc::clone(&frame_ids_slot);
    let pid_c = Arc::clone(&page_id_slot);
    let landed_c = Arc::clone(&landed_slot);
    let chat_c = chat_id.to_owned();
    let imgs = images.to_vec();

    let before_write: Option<BeforeWriteHook<'static>> = should_save.map(|check| {
        let refused_c = Arc::clone(&refused);
        Box::new(move || {
            Box::pin(async move {
                if check().await {
                    Ok(())
                } else {
                    refused_c.store(true, Ordering::SeqCst);
                    Err(unchanged_update_err())
                }
            })
                as BoxFuture<'static, Result<(), crate::canvas_tools::runtime_support::DesignCanvasStoreError>>
        }) as BeforeWriteHook<'static>
    });

    let res = store
        .update_try(
            chat_id,
            move |doc| {
                let view = view_of.resolve(&doc);
                *pid_c.lock().unwrap_or_else(|e| e.into_inner()) = view.page_id.clone();
                if imgs.is_empty() {
                    return Err(unchanged_update_err());
                }
                let placed = place_image_frames(&doc, &imgs, new_id, &view);
                *fids_c.lock().unwrap_or_else(|e| e.into_inner()) = placed.frame_ids;
                if !placed.changed {
                    return Err(unchanged_update_err());
                }
                let landed = landed_page_id(&doc, &placed.doc, &view.page_id);
                *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(landed.clone());
                Ok(with_lazy_claim(&placed.doc, &chat_c, &landed, None))
            },
            ChatUpdateOptions { workspace_id: Some(workspace_id.clone()), before_write, by_person: false },
        )
        .await;

    match res {
        Ok(read) => {
            broadcast(DesignCanvasUpdated {
                workspace_id: workspace_id.clone(),
                chat_id: chat_id.to_owned(),
                revision: read.doc.revision,
                aiden_turn: None,
                step: None,
            });
            let landed = landed_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            claim_with_room(ClaimWithRoomInput {
                chat_id,
                workspace_id: &workspace_id,
                page_id: landed.as_deref(),
                saved: &read.doc,
                store,
                is_live,
                broadcast,
                still_owned: None,
            })
            .await;
            Ok(Some(PlacedImagesOutcome {
                frame_ids: frame_ids_slot.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                page_id: page_id_slot.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            }))
        }
        Err(err) if is_unchanged_update_err(&err) => {
            if refused.load(Ordering::SeqCst) {
                Ok(None)
            } else {
                Ok(Some(PlacedImagesOutcome {
                    frame_ids: frame_ids_slot.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                    page_id: page_id_slot.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                }))
            }
        }
        Err(err) => Err(err.to_string()),
    }
}
