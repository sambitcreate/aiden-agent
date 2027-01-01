//! The browser toolbar's Screenshot (`browser-panel.tsx`): capture the page, `save_image` asks
//! where to save it (`dialog.showSaveDialog`, `browser-screenshot.png`, PNG filter) and writes
//! it, and only a written file shows `toast.success("Screenshot saved", { description: path,
//! action: "Copy image" })` (`savedBrowserScreenshotPath(saved)`). A cancelled dialog shows nothing.

use aiden_browser::types::{BrowserCommandResult, BrowserImage};
use base64::Engine as _;
use rune::Tx;

use crate::app::App;

/// The toast action id: "Copy image" for the screenshot saved at the path after the prefix.
pub const COPY_ACTION_PREFIX: &str = "browser-screenshot-copy:";

/// `run({ action: "save_image", image })` and the "Screenshot saved" toast.
pub fn save(image: BrowserImage, tx: &mut Tx) {
    let options = rune::FileDialogOptions {
        file_name: Some("browser-screenshot.png".to_owned()),
        filters: vec![("PNG image".to_owned(), vec!["png".to_owned()])],
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |s: &mut App, result, _tx: &mut Tx| {
        let path = match result {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                s.browser.ui.error = Some(error.to_string());
                return;
            }
        };
        // `this.validImage(command.image)` then `fs.writeFile(filePath, Buffer.from(data, "base64"))`.
        let target = path.clone();
        let write = move || {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(image.data.as_bytes())
                .map_err(|_| "Invalid browser image.".to_owned())?;
            std::fs::write(&target, bytes).map_err(|e| e.to_string())
        };
        let landed = move |s: &mut App, written: Result<(), String>| match written {
            Ok(()) => saved(s, &path),
            Err(error) => s.browser.ui.error = Some(error),
        };
        if let Err(error) = s.write_apart(write, landed) {
            s.browser.ui.error = Some(error);
        }
    });
}

/// The file is written: "Screenshot saved".
fn saved(s: &mut App, path: &std::path::Path) {
    let ws = s.active_browser_workspace_id();
    let saved = BrowserCommandResult {
        state: s.services.browser.get_state(&ws),
        tab_id: None,
        value: Some(serde_json::json!({ "path": path.to_string_lossy() })),
    };
    if let Some(path) = aiden_browser::ui_state::saved_browser_screenshot_path(Some(&saved)) {
        let spec = aiden_ui::toast::ToastSpec {
            kind: aiden_ui::toast::ToastKind::Success,
            title: "Screenshot saved".to_owned(),
            description: Some(path.clone()),
            action: Some(aiden_ui::toast::ToastAction {
                label: "Copy image".to_owned(),
                id: format!("{COPY_ACTION_PREFIX}{path}"),
            }),
            ..aiden_ui::toast::ToastSpec::default()
        };
        let now = s.now() as f64;
        s.toasts.push(spec, crate::app::toast_height(true), now);
    }
}

/// The toast's "Copy image" (`copyBrowserImage(image)`); a failure says
/// "Could not copy the screenshot.". Returns whether `action` was this toast's.
pub fn toast_action(s: &mut App, action: &str, tx: &mut Tx) -> bool {
    let Some(path) = action.strip_prefix(COPY_ACTION_PREFIX) else { return false };
    match std::fs::read(path).ok().and_then(rune::ClipboardImage::from_png) {
        Some(png) => tx.copy_rich(rune::ClipboardContent::new("").with_image(png)),
        None => s.toast_error_now("Could not copy the screenshot.", None),
    }
    true
}
