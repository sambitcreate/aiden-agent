//! App labels for the Add -> Page from app picker and Styles frame titles
//! (`main/services/design-canvas/app-labels.ts`).

use aiden_design_core::design_app::DesignAppsSnapshot;
use indexmap::IndexMap;

/// An app root and its display label in the design picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignPickerApp {
    /// App root (`.` or POSIX relative path).
    pub app_root: String,
    /// Display label.
    pub label: String,
}

/// The workspace's app roots with their labels: candidates, then started or attached apps,
/// then `canvas.json`'s choices.
pub fn design_picker_apps(snapshot: &DesignAppsSnapshot) -> Vec<DesignPickerApp> {
    let mut apps: IndexMap<String, String> = IndexMap::new();
    for candidate in &snapshot.candidates {
        let label = match &candidate.name {
            Some(name) => name.clone(),
            None if candidate.app_root == "." => candidate.framework_label.clone(),
            None => candidate.app_root.clone(),
        };
        apps.insert(candidate.app_root.clone(), label);
    }
    for app in &snapshot.apps {
        if !apps.contains_key(&app.app_root) {
            let label = if app.app_root == "." { app.framework_label.clone() } else { app.app_root.clone() };
            apps.insert(app.app_root.clone(), label);
        }
    }
    for root in &snapshot.chosen {
        if !apps.contains_key(root) {
            apps.insert(root.clone(), root.clone());
        }
    }
    apps.into_iter().map(|(app_root, label)| DesignPickerApp { app_root, label }).collect()
}

/// `app_root`'s label in the picker, or `app_root` itself when the snapshot doesn't know it,
/// so it is never empty.
pub fn design_app_label(snapshot: &DesignAppsSnapshot, app_root: &str) -> String {
    design_picker_apps(snapshot)
        .into_iter()
        .find(|app| app.app_root == app_root)
        .map(|app| app.label)
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| app_root.to_owned())
}
