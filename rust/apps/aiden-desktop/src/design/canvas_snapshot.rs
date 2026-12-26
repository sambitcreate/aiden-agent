//! `canvas_read { snapshot: true }`: the picture of the canvas a turn asks its window for
//! (`designCanvasSnapshots` in `llm-client.ts`).

use std::sync::Arc;
use std::time::Duration;

use aiden_design_canvas::canvas_store::canvas_snapshots::{SnapshotAbortSignal, SnapshotOwner};
use aiden_design_canvas::canvas_tools::tools::{SnapshotFn, ToolImage};
use aiden_design_core::app_devices::device_bucket;
use aiden_json::Object;

use super::runtime::DesktopDesignRuntime;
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
