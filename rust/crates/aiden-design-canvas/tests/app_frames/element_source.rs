//! port-of: main/services/design-canvas/app-frames/element-source.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use aiden_design_canvas::app_frames::element_source::{
    ELEMENT_SOURCE_MAX_BYTES, ElementSourceRequest, ResolvedElementSource, resolve_element_source,
};
use aiden_design_core::inspect_values::DesignInspectSourceBase;

fn write_file(base: &Path, rel: &str, contents: &str) {
    let full = base.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, contents).unwrap();
}

/// ts: an app-relative path resolves inside the app root to a workspace-relative path
#[tokio::test]
async fn app_relative_path_resolves_inside_app_root() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "web/src/Pricing.tsx", "line1\nline2\nline3\n");
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest {
            app_root: "web".to_owned(),
            path: "src/Pricing.tsx".to_owned(),
            line: Some(2),
            base: None,
        },
        None,
    )
    .await;
    assert_eq!(res, Some(ResolvedElementSource { path: "web/src/Pricing.tsx".to_owned(), line: Some(2) }));
}

/// ts: a design app's workspace-based stamp resolves inside the workspace
#[tokio::test]
async fn design_app_workspace_stamp_resolves_inside_workspace() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "components/Card.tsx", "export const Card = () => null;\n");
    write_file(ws.path(), "design-app/src/App.tsx", "export const App = () => null;\n");
    write_file(ws.path(), "design-app/package.json", r#"{"name":"design-app","private":true,"aiden":{"designApp":1}}"#);
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest {
            app_root: "design-app".to_owned(),
            path: "components/Card.tsx".to_owned(),
            line: Some(1),
            base: Some(DesignInspectSourceBase::Workspace),
        },
        None,
    )
    .await;
    assert_eq!(res, Some(ResolvedElementSource { path: "components/Card.tsx".to_owned(), line: Some(1) }));
}

/// ts: an ordinary app that claims a workspace base stays inside its own root
#[tokio::test]
async fn ordinary_app_claiming_workspace_base_stays_in_own_root() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "other/Secret.tsx", "export {};\n");
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest {
            app_root: "web".to_owned(),
            path: "other/Secret.tsx".to_owned(),
            line: Some(1),
            base: Some(DesignInspectSourceBase::Workspace),
        },
        None,
    )
    .await;
    assert_eq!(res, None);
}

/// ts: a folder swapped for a link to outside the workspace after the request arrives is never read
#[tokio::test]
async fn toctou_folder_swap_to_symlink_never_read() {
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write_file(outside.path(), "App.tsx", "outside\n");
    write_file(ws.path(), "web/src/App.tsx", "inside\n");

    let src_dir = ws.path().join("web/src");
    let outside_path = outside.path().to_path_buf();
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest { app_root: "web".to_owned(), path: "src/App.tsx".to_owned(), line: Some(1), base: None },
        Some(Box::new(move || {
            Box::pin(async move {
                fs::remove_dir_all(&src_dir).unwrap();
                symlink(&outside_path, &src_dir).unwrap();
            })
        })),
    )
    .await;
    assert_eq!(res, None);
}

/// ts: a link anywhere on the path refuses
#[tokio::test]
async fn symlink_anywhere_on_path_refuses() {
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write_file(outside.path(), "Real.tsx", "x\n");
    fs::create_dir_all(ws.path().join("web/src")).unwrap();
    symlink(outside.path().join("Real.tsx"), ws.path().join("web/src/Link.tsx")).unwrap();

    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest {
            app_root: "web".to_owned(),
            path: "src/Link.tsx".to_owned(),
            line: Some(1),
            base: None,
        },
        None,
    )
    .await;
    assert_eq!(res, None);
}

/// ts: a path outside the root, a folder, a missing file or a 5 MiB file refuses
#[tokio::test]
async fn outside_folder_missing_or_oversize_refuses() {
    let ws = tempfile::tempdir().unwrap();
    fs::create_dir_all(ws.path().join("web/src/Dir.tsx")).unwrap();
    write_file(ws.path(), "outside.tsx", "x\n");
    let big = "a".repeat(ELEMENT_SOURCE_MAX_BYTES as usize + 1024);
    write_file(ws.path(), "web/src/Big.tsx", &big);

    for path in ["../outside.tsx", "src/Dir.tsx", "src/Missing.tsx", "src/Big.tsx"] {
        let res = resolve_element_source(
            ws.path(),
            &ElementSourceRequest { app_root: "web".to_owned(), path: path.to_owned(), line: Some(1), base: None },
            None,
        )
        .await;
        assert_eq!(res, None, "{path}");
    }
}

/// ts: hidden segments, node_modules and credential paths refuse even when the file exists
#[tokio::test]
async fn hidden_node_modules_and_credentials_refuse() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "web/.secret/App.tsx", "x\n");
    write_file(ws.path(), "web/node_modules/pkg/index.js", "x\n");
    write_file(ws.path(), "web/.env.tsx", "x\n");

    for path in [".secret/App.tsx", "node_modules/pkg/index.js", ".env.tsx"] {
        let res = resolve_element_source(
            ws.path(),
            &ElementSourceRequest { app_root: "web".to_owned(), path: path.to_owned(), line: Some(1), base: None },
            None,
        )
        .await;
        assert_eq!(res, None, "{path}");
    }
}

/// ts: a file that isn't a source or style file refuses
#[tokio::test]
async fn non_source_extension_refuses() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "web/src/secret.pem", "KEY\n");
    write_file(ws.path(), "web/src/data.json", "{}\n");
    for path in ["src/secret.pem", "src/data.json"] {
        let res = resolve_element_source(
            ws.path(),
            &ElementSourceRequest { app_root: "web".to_owned(), path: path.to_owned(), line: None, base: None },
            None,
        )
        .await;
        assert_eq!(res, None, "{path}");
    }
}

/// ts: a symlinked app root refuses
#[tokio::test]
async fn symlinked_app_root_refuses() {
    let ws = tempfile::tempdir().unwrap();
    let real_app = tempfile::tempdir().unwrap();
    write_file(real_app.path(), "src/App.tsx", "export {};\n");
    symlink(real_app.path(), ws.path().join("web")).unwrap();

    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest { app_root: "web".to_owned(), path: "src/App.tsx".to_owned(), line: Some(1), base: None },
        None,
    )
    .await;
    assert_eq!(res, None);
}

/// ts: an app at the workspace root (appRoot '.') resolves src/App.tsx
#[tokio::test]
async fn app_at_workspace_root_dot_resolves() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "src/App.tsx", "export const App = () => null;\n");
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest { app_root: ".".to_owned(), path: "src/App.tsx".to_owned(), line: Some(1), base: None },
        None,
    )
    .await;
    assert_eq!(res, Some(ResolvedElementSource { path: "src/App.tsx".to_owned(), line: Some(1) }));
}

/// ts: extensions are matched lower-cased: src/App.TSX resolves, src/KEY.PEM doesn't
#[tokio::test]
async fn extensions_matched_lowercased() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "web/src/App.TSX", "export {};\n");
    write_file(ws.path(), "web/src/KEY.PEM", "secret\n");

    let ok = resolve_element_source(
        ws.path(),
        &ElementSourceRequest { app_root: "web".to_owned(), path: "src/App.TSX".to_owned(), line: Some(1), base: None },
        None,
    )
    .await;
    assert_eq!(ok, Some(ResolvedElementSource { path: "web/src/App.TSX".to_owned(), line: Some(1) }));

    let bad = resolve_element_source(
        ws.path(),
        &ElementSourceRequest { app_root: "web".to_owned(), path: "src/KEY.PEM".to_owned(), line: Some(1), base: None },
        None,
    )
    .await;
    assert_eq!(bad, None);
}

/// ts: a line past the file's end keeps the path and drops the line
#[tokio::test]
async fn line_past_file_end_drops_line_keeps_path() {
    let ws = tempfile::tempdir().unwrap();
    write_file(ws.path(), "web/src/App.tsx", "line1\nline2\n");
    let res = resolve_element_source(
        ws.path(),
        &ElementSourceRequest {
            app_root: "web".to_owned(),
            path: "src/App.tsx".to_owned(),
            line: Some(999),
            base: None,
        },
        None,
    )
    .await;
    assert_eq!(res, Some(ResolvedElementSource { path: "web/src/App.tsx".to_owned(), line: None }));
}

/// ts: a symlinked workspace path is read through its real path
#[tokio::test]
async fn symlinked_workspace_path_resolved_through_realpath() {
    let real_ws = tempfile::tempdir().unwrap();
    write_file(real_ws.path(), "web/src/App.tsx", "export {};\n");
    let link_parent = tempfile::tempdir().unwrap();
    let ws_link = link_parent.path().join("ws-link");
    symlink(real_ws.path(), &ws_link).unwrap();

    let res = resolve_element_source(
        &ws_link,
        &ElementSourceRequest { app_root: "web".to_owned(), path: "src/App.tsx".to_owned(), line: Some(1), base: None },
        None,
    )
    .await;
    assert_eq!(res, Some(ResolvedElementSource { path: "web/src/App.tsx".to_owned(), line: Some(1) }));
}
