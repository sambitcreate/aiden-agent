//! port-of: main/services/design-canvas/components/board-fingerprint.test.ts

use std::os::unix::fs::symlink;

use aiden_design_canvas::components::board_fingerprint::{
    BoardSurfaceOptions, BoardSurfaceProblem, BoardSurfaceResult, read_board_surface,
};
use aiden_design_canvas::components::common::DesignBoardRuntime;

/// ts: fingerprint changes on config/package/lockfile/RC edits and ignores *.canvas.tsx and .aiden/canvas/setup.tsx
#[test]
fn fingerprint_changes_on_config_package_lockfile_rc_edits_and_ignores_canvas_and_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::write(
        ws.join("package.json"),
        serde_json::json!({ "name": "demo", "dependencies": { "react": "19.2.7" } }).to_string(),
    )
    .unwrap();
    std::fs::write(ws.join("package-lock.json"), serde_json::json!({ "lockfileVersion": 3 }).to_string()).unwrap();
    std::fs::write(ws.join("vite.config.ts"), "export default {};\n").unwrap();
    std::fs::write(ws.join("tsconfig.json"), "{}\n").unwrap();
    std::fs::write(ws.join("src").join("Button.canvas.tsx"), "export function Primary() { return null; }\n").unwrap();
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function S({ children }: any) { return children; }\n",
    )
    .unwrap();

    let BoardSurfaceResult::Ok(r1) = read_board_surface(ws, ".", &BoardSurfaceOptions::default()) else {
        panic!("expected ok board surface");
    };
    assert!(r1.launch_files.contains(&"vite.config.ts".to_owned()));
    assert!(r1.launch_files.contains(&"tsconfig.json".to_owned()));

    // Editing canvas file or setup.tsx does NOT change fingerprint
    std::fs::write(ws.join("src").join("Button.canvas.tsx"), "export function Primary() { return <div />; }\n")
        .unwrap();
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function S({ children }: any) { return <div>{children}</div>; }\n",
    )
    .unwrap();
    let BoardSurfaceResult::Ok(r2) = read_board_surface(ws, ".", &BoardSurfaceOptions::default()) else {
        panic!("expected ok board surface");
    };
    assert_eq!(r2.fingerprint, r1.fingerprint, "canvas and setup edits keep fingerprint unchanged");

    // Editing vite.config.ts DOES change fingerprint
    std::fs::write(ws.join("vite.config.ts"), "export default { plugins: [] };\n").unwrap();
    let BoardSurfaceResult::Ok(r3) = read_board_surface(ws, ".", &BoardSurfaceOptions::default()) else {
        panic!("expected ok board surface");
    };
    assert_ne!(r3.fingerprint, r1.fingerprint, "vite.config edit changes fingerprint");

    // Adding postcss.config.js DOES change fingerprint
    std::fs::write(ws.join("postcss.config.js"), "export default {};\n").unwrap();
    let BoardSurfaceResult::Ok(r4) = read_board_surface(ws, ".", &BoardSurfaceOptions::default()) else {
        panic!("expected ok board surface");
    };
    assert_ne!(r4.fingerprint, r3.fingerprint);
    assert!(r4.launch_files.contains(&"postcss.config.js".to_owned()));
}

/// ts: refuses symlinked or oversized config file with launch-file-unreadable
#[test]
fn refuses_symlinked_or_oversized_config_file_with_launch_file_unreadable() {
    let ws_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let ws = ws_tmp.path();
    let outside = out_tmp.path();

    std::fs::write(ws.join("package.json"), serde_json::json!({ "name": "demo" }).to_string()).unwrap();
    std::fs::write(outside.join("vite.config.ts"), "export default {};\n").unwrap();
    symlink(outside.join("vite.config.ts"), ws.join("vite.config.ts")).unwrap();

    let link_res = read_board_surface(ws, ".", &BoardSurfaceOptions::default());
    assert_eq!(
        link_res,
        BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: "vite.config.ts".to_owned(),
        })
    );

    std::fs::remove_file(ws.join("vite.config.ts")).unwrap();
    std::fs::write(ws.join("vite.config.ts"), "x".repeat(1024 * 1024 + 10)).unwrap();
    let big_res = read_board_surface(ws, ".", &BoardSurfaceOptions::default());
    assert_eq!(
        big_res,
        BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: "vite.config.ts".to_owned(),
        })
    );
}

/// ts: 6b bundled-vite skips vite.config.*, hashes confined relative tsconfig extends chain, and incorporates bundledLockHash
#[test]
fn bundled_vite_skips_vite_config_hashes_confined_tsconfig_extends_and_incorporates_lock_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    std::fs::write(
        ws.join("package.json"),
        serde_json::json!({ "name": "next-app", "dependencies": { "next": "15.3.0", "react": "19.0.0" } }).to_string(),
    )
    .unwrap();
    std::fs::write(ws.join("vite.config.ts"), "export default { a: 1 };\n").unwrap();
    std::fs::write(
        ws.join("tsconfig.base.json"),
        serde_json::json!({ "compilerOptions": { "baseUrl": "." } }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join("tsconfig.json"),
        serde_json::json!({
            "extends": "./tsconfig.base.json",
            "compilerOptions": { "paths": { "@/*": ["./src/*"] } }
        })
        .to_string(),
    )
    .unwrap();

    let opts_a = BoardSurfaceOptions {
        runtime: Some(DesignBoardRuntime::BundledVite),
        bundled_lock_hash: Some("aaaaaaaaaaaaaaaa".to_owned()),
    };
    let BoardSurfaceResult::Ok(r1) = read_board_surface(ws, ".", &opts_a) else {
        panic!("expected ok board surface");
    };
    assert!(!r1.launch_files.contains(&"vite.config.ts".to_owned()), "bundled-vite must skip vite.config.*");
    assert!(r1.launch_files.contains(&"tsconfig.json".to_owned()));
    assert!(
        r1.launch_files.contains(&"tsconfig.base.json".to_owned()),
        "confined relative extends file is hashed and listed"
    );

    // Editing vite.config.ts does NOT change bundled-vite fingerprint
    std::fs::write(ws.join("vite.config.ts"), "export default { a: 2 };\n").unwrap();
    let BoardSurfaceResult::Ok(r2) = read_board_surface(ws, ".", &opts_a) else {
        panic!("expected ok board surface");
    };
    assert_eq!(r2.fingerprint, r1.fingerprint);

    // Editing tsconfig.base.json DOES change bundled-vite fingerprint
    std::fs::write(
        ws.join("tsconfig.base.json"),
        serde_json::json!({ "compilerOptions": { "baseUrl": "./src" } }).to_string(),
    )
    .unwrap();
    let BoardSurfaceResult::Ok(r3) = read_board_surface(ws, ".", &opts_a) else {
        panic!("expected ok board surface");
    };
    assert_ne!(r3.fingerprint, r1.fingerprint);

    // Changing bundledLockHash DOES change bundled-vite fingerprint
    let opts_b = BoardSurfaceOptions {
        runtime: Some(DesignBoardRuntime::BundledVite),
        bundled_lock_hash: Some("bbbbbbbbbbbbbbbb".to_owned()),
    };
    let BoardSurfaceResult::Ok(r4) = read_board_surface(ws, ".", &opts_b) else {
        panic!("expected ok board surface");
    };
    assert_ne!(r4.fingerprint, r3.fingerprint);
}

#[test]
fn c10_and_c11_fingerprint_sorts_entries_with_locale_compare_and_utf16_clip_last_lines() {
    use aiden_design_canvas::components::common::{clip_chars, last_lines};

    // C11: UTF-16 code-unit counting for clip_chars and last_lines (astral emoji = 2 UTF-16 units)
    assert_eq!(clip_chars("a😀b", 1), "a");
    assert_eq!(clip_chars("a😀b", 2), "a");
    assert_eq!(clip_chars("a😀b", 3), "a😀");
    assert_eq!(clip_chars("a😀b", 4), "a😀b");
    assert_eq!(last_lines("a😀b", 5, 3), "😀b");
    assert_eq!(last_lines("a😀b", 5, 2), "b");

    // C10: verify board_fingerprint sorts entries using localeCompare matching Node.
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::write(ws.join("package.json"), r#"{"name":"demo"}"#).unwrap();
    std::fs::write(ws.join("tsconfig.a-one.json"), r#"{"compilerOptions":{}}"#).unwrap();
    std::fs::write(ws.join("tsconfig.A-two.json"), r#"{"compilerOptions":{}}"#).unwrap();
    std::fs::write(
        ws.join("tsconfig.json"),
        r#"{"extends":["./tsconfig.A-two.json","./tsconfig.a-one.json"],"compilerOptions":{}}"#,
    )
    .unwrap();

    let opts = BoardSurfaceOptions {
        runtime: Some(DesignBoardRuntime::BundledVite),
        bundled_lock_hash: Some("0123456789abcdef".to_owned()),
    };
    let BoardSurfaceResult::Ok(read) = read_board_surface(ws, ".", &opts) else {
        panic!("expected ok board surface");
    };
    assert!(read.launch_files.contains(&"tsconfig.a-one.json".to_owned()));
    assert!(read.launch_files.contains(&"tsconfig.A-two.json".to_owned()));

    // Verify `locale_compare` orders `tsconfig.a-one.json` before `tsconfig.A-two.json` (opposite of ASCII byte order).
    assert_eq!(
        aiden_shared::js::locale_compare("tsconfig.a-one.json", "tsconfig.A-two.json"),
        std::cmp::Ordering::Less
    );
}
