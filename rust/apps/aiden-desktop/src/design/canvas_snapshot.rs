//! `canvas_read { snapshot: true }`: the picture of the canvas a turn asks its window for
//! (`designCanvasSnapshots` in `llm-client.ts`).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aiden_design_canvas::canvas_store::canvas_snapshots::{
    DesignCanvasSnapshotRequest, SnapshotAbortSignal, SnapshotOwner, SnapshotOwnerIdentity,
};
use aiden_design_canvas::canvas_tools::tools::{SnapshotFn, ToolImage};
use aiden_design_core::app_devices::device_bucket;
use aiden_feature_design_mode::canvas_shell::ipc::CopyImageReply;
use aiden_json::Object;
use serde_json::{Value, json};

use super::ipc::{DesignUiEvent, DesktopDesignCanvasIpc};
use super::runtime::{DesignRuntimeNotification, DesktopConsentOwner, DesktopDesignRuntime};
use super::tools::DesignTurnToolsInput;

/// The turn's `snapshot`: the window that owns the reply captures the canvas it shows. A turn
/// nobody attends has no window, and gets none.
pub(super) fn snapshot_for(runtime: &Arc<DesktopDesignRuntime>, input: &DesignTurnToolsInput) -> SnapshotFn {
    let (runtime, chat_id) = (Arc::downgrade(runtime), input.chat_id.clone());
    let wanted = input.sees_images && input.attended;
    Arc::new(move |signal| {
        let (runtime, chat_id) = (runtime.clone(), chat_id.clone());
        Box::pin(async move {
            let runtime = runtime.upgrade().filter(|_| wanted)?;
            let owner = runtime.primary_owner()? as Arc<dyn SnapshotOwner>;
            let abort = SnapshotAbortSignal::new();
            let picture = runtime.snapshots.request(&chat_id, Some(owner), Some(abort.clone()));
            tokio::pin!(picture);
            let stopped = async {
                match signal {
                    // The tool's token can only be asked, not waited on.
                    Some(token) => {
                        while !token.is_aborted() {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                    None => std::future::pending().await,
                }
            };
            let picture = tokio::select! {
                picture = &mut picture => picture,
                () = stopped => {
                    abort.abort();
                    picture.await
                }
            }?;
            Some(ToolImage { data: picture.data, mime_type: picture.mime_type })
        })
    })
}

/// `design_app_frame_added`: who placed a live app frame, and only its viewport's device.
pub(super) fn report_app_frame_added(source: &str, viewport_width: i64) {
    let mut props = Object::new();
    props.insert("source", source.into());
    props.insert("device_bucket", device_bucket(viewport_width as f64).as_str().into());
    aiden_analytics::report::report_analytics_event("design_app_frame_added", Some(&props));
}

impl SnapshotOwner for DesktopConsentOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, _channel: &str, payload: DesignCanvasSnapshotRequest) -> Result<(), String> {
        if self.destroyed.load(Ordering::SeqCst) {
            return Err("Window owner is destroyed.".to_owned());
        }
        let DesignCanvasSnapshotRequest { request_id, chat_id } = payload;
        (self.notify)(DesignRuntimeNotification::SnapshotRequested { request_id, chat_id });
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(())
    }

    fn on_invalidated(&self, callback: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        self.add_invalidation_listener(callback)
    }
}

impl DesktopDesignRuntime {
    /// The window's answer to a [`DesignRuntimeNotification::SnapshotRequested`]: its picture, or
    /// `None` when the canvas is not on screen.
    pub fn answer_snapshot(&self, request_id: &str, data_url: Option<&str>) {
        if let Some(owner) = self.primary_owner() {
            let answerer = SnapshotOwnerIdentity {
                id: owner.window_id(),
                document_id: owner.doc_id().to_owned(),
                is_destroyed: SnapshotOwner::is_destroyed(owner.as_ref()),
            };
            self.snapshots.answer(request_id, data_url, &answerer);
        }
    }
}

impl DesktopDesignCanvasIpc {
    /// Takes a picture of the whole canvas, `size` points large, for a turn's request
    /// (`captureDesignFrame`) and emits [`DesignUiEvent::SnapshotCaptured`].
    pub fn capture_snapshot(&self, request_id: String, chat_id: String, epoch: u64, size: (f64, f64)) {
        let (ipc, sender) = (self.runtime.ipc_registry.clone(), self.event_for_sender());
        let args = vec![json!({ "x": 0, "y": 0, "width": size.0, "height": size.1 })];
        self.reply_with(async move {
            let shot = ipc.invoke("designCanvas:capture", sender, args).await.ok();
            let data_url = shot.and_then(|shot| parse_capture_rect_reply(&shot));
            DesignUiEvent::SnapshotCaptured { request_id, chat_id, epoch, data_url }
        });
    }
}

pub(super) fn parse_capture_rect_reply(val: &Value) -> Option<String> {
    val.get("dataUrl").and_then(Value::as_str).map(ToOwned::to_owned)
}

pub(super) fn parse_copy_image_reply(val: &Value) -> CopyImageReply {
    let width = val.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
    let height = val.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    if val.get("ok").and_then(Value::as_bool) == Some(true) && width > 0 && height > 0 {
        CopyImageReply::Ok { width, height }
    } else if let Some(err) = val.get("error").and_then(Value::as_str) {
        CopyImageReply::Error(err.to_owned())
    } else if width > 0 && height > 0 {
        CopyImageReply::Ok { width, height }
    } else {
        CopyImageReply::Error("Could not copy image.".to_owned())
    }
}
