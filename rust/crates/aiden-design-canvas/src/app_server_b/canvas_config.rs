//! Re-exports of canonical `canvas_store::canvas_config`
//! (`main/services/design-canvas/canvas-config.ts`) plus lightweight type bridges
//! for `app_server_a::server_core::WebAppDetection`.

use crate::app_server_a::server_core::{AppKind as ServerAppKind, WebAppDetection as ServerWebAppDetection};
use crate::canvas_store::canvas_config as canonical;

pub use crate::canvas_store::canvas_config::{
    AttachRoot, CANVAS_CONFIG_MAX_BYTES, CANVAS_CONFIG_PATH, CANVAS_CONFIG_VERSION, CanvasConfig, CanvasConfigApp,
    CanvasConfigInspection, CanvasConfigRouteLimits, CanvasConfigText, ParsedAttachUrl, SaveCanvasConfigChoice,
    SaveCanvasConfigOutcome, attach_roots, inspect_canvas_config, is_safe_script_name, is_safe_workspace_relative_path,
    parse_attach_url, parse_canvas_config, parse_canvas_config_object, read_canvas_config, read_canvas_config_text,
    save_canvas_config_app,
};

fn to_canvas_detection(detected: &ServerWebAppDetection) -> canonical::WebAppDetection {
    canonical::WebAppDetection {
        apps: detected
            .apps
            .iter()
            .map(|app| canonical::DetectedApp {
                root: app.root.clone(),
                kind: match app.kind {
                    ServerAppKind::Web => canonical::AppKind::Web,
                    ServerAppKind::ReactNonweb => canonical::AppKind::ReactNonweb,
                    ServerAppKind::None => canonical::AppKind::None,
                },
            })
            .collect(),
        truncated: detected.truncated,
    }
}

/// Scripted config entries whose root detection also sees as a web app, in file order, deduplicated.
pub fn configured_roots(config: Option<&CanvasConfig>, detected: &ServerWebAppDetection) -> Vec<String> {
    canonical::configured_roots(config, &to_canvas_detection(detected))
}

/// App roots design mode describes: configured scripted web roots, otherwise what detection decides.
pub fn described_roots(config: Option<&CanvasConfig>, detected: &ServerWebAppDetection) -> Vec<String> {
    canonical::described_roots(config, &to_canvas_detection(detected))
}
