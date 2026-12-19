//! port-of: main/services/design-canvas/app-labels.test.ts

use aiden_design_canvas::canvas_tools::app_labels::{design_app_label, design_picker_apps};
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
    FrameworkId,
};

fn empty_snapshot() -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "w".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: Vec::new(),
        chosen: Vec::new(),
    }
}

/// ts: designAppLabel gives a candidate's name, a started app's framework label for ., and the appRoot itself when it's not in the snapshot
#[test]
fn design_app_label_candidate_started_and_fallback() {
    let mut named = empty_snapshot();
    named.candidates = vec![
        DesignAppCandidate {
            app_root: "apps/web".to_owned(),
            framework: Some(FrameworkId::Next),
            framework_label: "Next.js".to_owned(),
            script: None,
            name: Some("Storefront".to_owned()),
            mock: None,
        },
        DesignAppCandidate {
            app_root: "apps/docs".to_owned(),
            framework: Some(FrameworkId::Vite),
            framework_label: "Vite".to_owned(),
            script: None,
            name: None,
            mock: None,
        },
    ];
    named.apps = vec![DesignAppStatus {
        workspace_id: "w".to_owned(),
        app_root: ".".to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: None,
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase: DesignAppPhase::Running,
        since: 0,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }];
    named.chosen = vec!["apps/kept".to_owned()];

    assert_eq!(design_app_label(&named, "apps/web"), "Storefront");
    assert_eq!(
        design_app_label(&named, "apps/docs"),
        "apps/docs",
        "a nameless candidate other than . goes by its folder"
    );
    assert_eq!(design_app_label(&named, "."), "Vite");
    assert_eq!(design_app_label(&named, "apps/kept"), "apps/kept");
    assert_eq!(design_app_label(&named, "apps/gone"), "apps/gone");
    assert_eq!(design_app_label(&empty_snapshot(), "."), ".", "never empty");
    let picker_roots: Vec<String> = design_picker_apps(&named).into_iter().map(|app| app.app_root).collect();
    assert_eq!(
        picker_roots,
        vec!["apps/web", "apps/docs", ".", "apps/kept"],
        "candidates, then started or attached apps, then canvas.json's choices"
    );
}
