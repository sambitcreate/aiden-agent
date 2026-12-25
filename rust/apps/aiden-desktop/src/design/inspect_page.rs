//! `canvas_inspect` and the check of a page Aiden just wrote (`inspectDesignFrame` in
//! `frame-render.ts`): the page is drawn offline where nobody sees it, and says what is wrong with it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_browser::engine::BrowserEngine;
use aiden_design_canvas::canvas_tools::inspect::{
    DESIGN_INSPECT_PROBE_STRING_CHARS, DesignInspectPicture, DesignInspectProbe, DesignInspectRequest,
    DesignInspectResult, design_inspect_picture_window, design_inspect_probe_script, inspect_design_page,
};
use aiden_design_canvas::canvas_tools::tools::{
    CanvasToolExecError, OfflineInspectAnswer, OfflineInspectFn, ToolImage,
};
use aiden_design_core::schema::DesignFrame;
use aiden_design_core::unicode_prefix::bounded_unicode_prefix;
use aiden_design_core::url::design_url;
use serde_json::Value;

use super::export_render::open_file_page;
use super::page_broker::DesignPageBroker;
use super::runtime::DesktopDesignRuntime;
use super::tools::DesignTurnToolsInput;

/// The most of a page one picture shows, in CSS pixels: the engine draws it in one view.
const PICTURE_MAX_SHOWN: i64 = 4_000;

/// Sets its flag when it goes away, so the hidden page closes with whoever waits for it.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// `inspectDesignPage` for one of the turn's page frames. Dropping the future closes the page.
pub(super) async fn inspect_frame(
    runtime: &Arc<DesktopDesignRuntime>,
    input: &DesignTurnToolsInput,
    frame: &DesignFrame,
    picture_top: Option<i64>,
    sees_images: bool,
) -> Result<DesignInspectResult, String> {
    let engine = runtime.browser_engine().ok_or("No browser engine.")?;
    // The canvas's own grant: another folder would take it away from the frames it shows.
    let root = runtime.workspace_record(&input.workspace_id).and_then(|workspace| workspace.folder_path);
    let root = root.ok_or("The chat's folder is gone.")?;
    let grant = runtime.grants.issue(&input.chat_id, &root.to_string_lossy());
    let broker = Arc::clone(&runtime.page_broker);
    let stopped = StopOnDrop(Arc::default());
    let flag = Arc::clone(&stopped.0);
    inspect_design_page(
        &root,
        frame,
        |path| design_url(&grant, path),
        move |request| async move {
            tokio::task::spawn_blocking(move || look(engine, &broker, &request, flag))
                .await
                .map_err(|error| error.to_string())?
        },
        picture_top,
        sees_images,
    )
    .await
}

/// `inspectInWindow`. Blocks; run it off the async workers.
fn look(
    engine: Arc<dyn BrowserEngine>,
    broker: &Arc<DesignPageBroker>,
    request: &DesignInspectRequest,
    stopped: Arc<AtomicBool>,
) -> Result<DesignInspectProbe, String> {
    let page = open_file_page(engine, broker, &request.url, request.width, stopped)?.at_design_scale();
    let height = page.height_at(request.width)?;
    let picture = match request.picture_top {
        Some(top) => {
            let part = design_inspect_picture_window(request.width, height, top as f64);
            let shown = part.height.min(PICTURE_MAX_SHOWN);
            let data = page.jpeg(request.width, part.top, shown, part.scale)?;
            Some(DesignInspectPicture { data, mime_type: "image/jpeg".to_owned(), top: part.top, height: shown })
        }
        None => None,
    };
    let targets: Vec<&str> = request.tweak_targets.iter().map(String::as_str).collect();
    let seen = page.evaluate(&design_inspect_probe_script(&targets, request.width))?;
    let faults = page.faults();
    let mut tweaks_read = strings(&seen["tweaksRead"]);
    tweaks_read.retain(|name| request.tweak_targets.contains(name));
    Ok(DesignInspectProbe {
        height,
        scroll_width: seen["scrollWidth"].as_f64().unwrap_or_default() as i64,
        hides_sideways: seen["hidesSideways"] == Value::Bool(true),
        overflowing: strings(&seen["overflowing"]),
        console: faults.console,
        broken_images: strings(&seen["brokenImages"]),
        missing_files: faults.missing_files,
        failed_fonts: strings(&seen["failedFonts"]),
        tweaks_read,
        reads_theme: seen["readsTheme"] == Value::Bool(true),
        picture,
    })
}

/// Up to 50 of the strings the page handed back, each cut short: the page chose them.
fn strings(value: &Value) -> Vec<String> {
    let listed = value.as_array().map(Vec::as_slice).unwrap_or_default();
    let texts = listed.iter().filter_map(Value::as_str).take(50);
    texts.map(|text| bounded_unicode_prefix(text, DESIGN_INSPECT_PROBE_STRING_CHARS).to_owned()).collect()
}

/// The turn's `inspect` for `canvas_inspect`.
pub(super) fn inspect_for(runtime: &Arc<DesktopDesignRuntime>, input: &DesignTurnToolsInput) -> OfflineInspectFn {
    let (runtime, input) = (Arc::downgrade(runtime), input.clone());
    Arc::new(move |frame, top, picture, signal| {
        let (runtime, input) = (runtime.clone(), input.clone());
        Box::pin(async move {
            let Some(runtime) = runtime.upgrade() else {
                return Err(CanvasToolExecError::Fatal("The design canvas was closed.".to_owned()));
            };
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
            let top = picture.then_some(top as i64);
            tokio::select! {
                seen = inspect_frame(&runtime, &input, &frame, top, input.sees_images) => {
                    let seen = seen.map_err(CanvasToolExecError::Fatal)?;
                    let image = seen.image.map(|image| ToolImage { data: image.data, mime_type: image.mime_type });
                    Ok(OfflineInspectAnswer { text: seen.text, image })
                }
                () = stopped => Err(CanvasToolExecError::Aborted("The inspect was stopped.".to_owned())),
            }
        })
    })
}
