//! port-of: main/services/design-canvas/app-server/mock-app.test.ts

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_design_canvas::app_server_b::canvas_config::{CanvasConfigInspection, SaveCanvasConfigOutcome};
use aiden_design_canvas::app_server_b::launch_support::BoxFuture;
use aiden_design_canvas::app_server_b::mock_app::{
    CanvasConfigSaveStatus, DesignMdContentReader, FirstMockConfigInput, MockDesignMd, MockDesignMdStarterReason,
    MockWriteFailureStep, MockWriteResult, PageFileFs, PageFsError, ReadTemplateResult, RealDesignMdReader,
    TEMPLATE_LIMITS, WriteMockAppOptions, create_page_file, design_app_template_dir, draft_mock_design_md,
    e2e_design_app_node_modules, first_mock_config, link_design_app_node_modules, mock_files, mock_folder_states,
    read_mock_inputs, read_template, write_mock_app,
};
use aiden_design_canvas::app_server_b::mock_app_core::{DesignMockKind, MOCK_FOLDERS, MockConfigFile, MockFolderState};
use aiden_design_canvas::app_server_b::server_core::{DesktopShell, WorkspacePatterns};
use aiden_design_canvas::design_md::lint_client::LintFailureStatus;
use aiden_design_canvas::design_md::linter::DesignMdExportFormat;
use aiden_design_canvas::design_md::reader::{DesignMdContentExportState, DesignMdContentState, DesignMdReaderDeps};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const STYLES: &str = ":root { --primary: #1a1c1e; --surface: #ffffff; --font-sans: Inter, sans-serif; }\n.dark { --primary: #fafafa; }\n";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn template_dir() -> PathBuf {
    repo_root().join("resources/design-app-template")
}

fn load_template() -> BTreeMap<String, Vec<u8>> {
    match read_template(&template_dir(), TEMPLATE_LIMITS) {
        ReadTemplateResult::Ok(files) => files,
        ReadTemplateResult::TemplateProblem => panic!("failed to read template"),
    }
}

fn temp_dir(files: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for &(rel, text) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, text).unwrap();
    }
    (dir, root)
}

fn list_all(dir: &Path, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let ft = entry.file_type().unwrap();
        if ft.is_dir() {
            out.extend(list_all(&entry.path(), &rel));
        } else {
            out.push(rel);
        }
    }
    out.sort();
    out
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn default_opts(signal: &CancellationToken) -> WriteMockAppOptions<'_> {
    WriteMockAppOptions { signal, fs: None, after_folder: None, before_verify: None, save_config: None }
}

fn real_reader() -> RealDesignMdReader {
    RealDesignMdReader::new(DesignMdReaderDeps::default())
}

fn starter_design_md() -> MockDesignMd {
    MockDesignMd::Starter { style_sources: Vec::new(), reason: MockDesignMdStarterReason::NoTokens }
}

/// ts: designAppTemplateDir is the packaged resource, or the repository's in development
#[test]
fn design_app_template_dir_is_packaged_or_repo_in_dev() {
    assert_eq!(
        design_app_template_dir(true, Path::new("/A.app/Contents/Resources"), Path::new("/x")),
        PathBuf::from("/A.app/Contents/Resources/design-app-template")
    );
    assert_eq!(
        design_app_template_dir(false, Path::new("/r"), Path::new("/repo")),
        PathBuf::from("/repo/resources/design-app-template")
    );
}

/// ts: a starter scaffold writes the template's files exactly and adds the canvas.json entry
#[tokio::test]
async fn starter_scaffold_writes_template_files_exactly_and_adds_canvas_json_entry() {
    let (_d, ws) = temp_dir(&[(
        ".aiden/canvas.json",
        &json!({ "version": 1, "apps": [{ "root": "docs", "note": "kept" }], "extra": true }).to_string(),
    )]);
    let files = load_template();
    let config = first_mock_config(
        &ws,
        FirstMockConfigInput { kind: DesignMockKind::Starter, source: None, shell: None, react_native: false },
        None,
    );
    let signal = CancellationToken::new();
    let built = mock_files(&files, &config, &starter_design_md());
    let result = write_mock_app(&ws, "design-app", &built, default_opts(&signal)).await.unwrap();
    let expected_keys: Vec<String> = files.keys().cloned().collect();
    assert_eq!(
        result,
        MockWriteResult::Ok { written: expected_keys.clone(), canvas_config: CanvasConfigSaveStatus::Saved }
    );
    assert_eq!(list_all(&ws.join("design-app"), ""), expected_keys);
    for (rel, bytes) in &files {
        assert_eq!(fs::read(ws.join("design-app").join(rel)).unwrap(), *bytes, "{rel}");
    }
    let saved: Value = serde_json::from_str(&fs::read_to_string(ws.join(".aiden/canvas.json")).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({ "version": 1, "apps": [{ "root": "docs", "note": "kept" }, { "root": "design-app", "script": "dev" }], "extra": true })
    );
    let mode = fs::symlink_metadata(ws.join("design-app/package.json")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o111, 0, "no file is executable");
}

/// ts: a react-nonweb scaffold writes the alias, stubs and globals
#[tokio::test]
async fn react_nonweb_scaffold_writes_alias_stubs_and_globals() {
    let (_d, ws) = temp_dir(&[
        (
            "package.json",
            r#"{"name":"desk","devDependencies":{"electron":"43.0.0"},"dependencies":{"react":"19.2.7"}}"#,
        ),
        ("src/renderer/App.tsx", "export default () => null;\n"),
        (
            "src/preload.ts",
            "import { contextBridge } from \"electron\";\ncontextBridge.exposeInMainWorld(\"api\", { ping: () => 1 });\n",
        ),
        ("node_modules/x/preload.ts", "contextBridge.exposeInMainWorld(\"vendored\", {});\n"),
    ]);
    let config = first_mock_config(
        &ws,
        FirstMockConfigInput {
            kind: DesignMockKind::ReactNonweb,
            source: Some("."),
            shell: Some(DesktopShell::Electron),
            react_native: false,
        },
        None,
    );
    let mut expected_aliases = IndexMap::new();
    expected_aliases.insert("@app".to_owned(), "src/renderer".to_owned());
    let mut expected_stubs = IndexMap::new();
    expected_stubs.insert("electron".to_owned(), "src/stubs/electron.ts".to_owned());
    expected_stubs.insert("@electron/remote".to_owned(), "src/stubs/electron.ts".to_owned());
    assert_eq!(
        config,
        MockConfigFile {
            version: 1,
            kind: DesignMockKind::ReactNonweb,
            source: Some(".".to_owned()),
            aliases: expected_aliases,
            stubs: expected_stubs,
            globals: vec!["api".to_owned()],
        }
    );
    let signal = CancellationToken::new();
    let built = mock_files(&load_template(), &config, &starter_design_md());
    assert!(matches!(
        write_mock_app(&ws, "design-app", &built, default_opts(&signal)).await.unwrap(),
        MockWriteResult::Ok { .. }
    ));
    let written_cfg: MockConfigFile =
        serde_json::from_str(&fs::read_to_string(ws.join("design-app/aiden.mock.json")).unwrap()).unwrap();
    assert_eq!(written_cfg, config);

    let (_dn, native) = temp_dir(&[("apps/mobile/src/App.tsx", ""), ("apps/mobile/package.json", "{}")]);
    let native_cfg = first_mock_config(
        &native,
        FirstMockConfigInput {
            kind: DesignMockKind::ReactNonweb,
            source: Some("apps/mobile"),
            shell: None,
            react_native: true,
        },
        None,
    );
    assert_eq!(native_cfg.aliases.get("@app").map(String::as_str), Some("apps/mobile/src"));
    assert!(native_cfg.stubs.is_empty());
    assert!(native_cfg.globals.is_empty());

    let (_do, outside) = temp_dir(&[("ui/App.tsx", "")]);
    let (_dl, linked) = temp_dir(&[("package.json", "{}")]);
    symlink(outside.join("ui"), linked.join("src")).unwrap();
    let linked_cfg = first_mock_config(
        &linked,
        FirstMockConfigInput {
            kind: DesignMockKind::ReactNonweb,
            source: Some("."),
            shell: Some(DesktopShell::Tauri),
            react_native: false,
        },
        None,
    );
    assert!(linked_cfg.aliases.is_empty());
}

/// ts: nothing is overwritten: a folder or file that appears first makes the write fail and stays as it was
#[tokio::test]
async fn nothing_is_overwritten_when_folder_or_file_appears_first() {
    let files = load_template();
    let signal = CancellationToken::new();

    let (_d1, ws) = temp_dir(&[("design-app/README.md", "mine\n")]);
    assert_eq!(
        write_mock_app(&ws, "design-app", &files, default_opts(&signal)).await.unwrap(),
        MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: vec![] }
    );
    assert_eq!(fs::read_to_string(ws.join("design-app/README.md")).unwrap(), "mine\n");
    assert_eq!(list_all(&ws.join("design-app"), ""), vec!["README.md"]);

    let (_d2, theirs) = temp_dir(&[("design-app/notes.txt", "mine\n")]);
    assert_eq!(
        write_mock_app(&theirs, "design-app", &files, default_opts(&signal)).await.unwrap(),
        MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: vec![] }
    );
    assert_eq!(list_all(&theirs.join("design-app"), ""), vec!["notes.txt"]);

    let (_d3, raced) = temp_dir(&[]);
    let raced_clone = raced.clone();
    let mut hook = |rel: &str| {
        if rel == "design-app" {
            fs::write(raced_clone.join("design-app/README.md"), "mine\n").unwrap();
        }
    };
    let result = write_mock_app(
        &raced,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: None,
            after_folder: Some(&mut hook),
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    let MockWriteResult::Err { kept, .. } = result else { panic!("expected failure") };
    assert_eq!(fs::read_to_string(raced.join("design-app/README.md")).unwrap(), "mine\n");
    let mut expected_on_disk = kept.clone();
    expected_on_disk.push("README.md".to_owned());
    expected_on_disk.sort();
    assert_eq!(list_all(&raced.join("design-app"), ""), expected_on_disk);
    assert!(!kept.contains(&"package.json".to_owned()));
}

/// ts: a link anywhere on the path refuses and leaves its target untouched
#[tokio::test]
async fn link_anywhere_on_path_refuses_and_leaves_target_untouched() {
    let files = load_template();
    let signal = CancellationToken::new();
    let (_do, outside) = temp_dir(&[]);
    let (_dw, ws) = temp_dir(&[]);
    symlink(&outside, ws.join("design-app")).unwrap();
    assert!(matches!(
        write_mock_app(&ws, "design-app", &files, default_opts(&signal)).await.unwrap(),
        MockWriteResult::Err { .. }
    ));
    assert!(fs::read_dir(&outside).unwrap().next().is_none());

    let (_ds, swapped) = temp_dir(&[]);
    let swapped_clone = swapped.clone();
    let outside_clone = outside.clone();
    let mut hook = |rel: &str| {
        if rel == "design-app/src" {
            fs::remove_dir(swapped_clone.join("design-app/src")).unwrap();
            symlink(&outside_clone, swapped_clone.join("design-app/src")).unwrap();
        }
    };
    let result = write_mock_app(
        &swapped,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: None,
            after_folder: Some(&mut hook),
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    assert!(matches!(result, MockWriteResult::Err { .. }));
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

/// ts: a failure halfway removes nothing, names what was written, and leaves no marker, so the folder isn't a design app
#[tokio::test]
async fn failure_halfway_removes_nothing_names_written_and_leaves_no_marker() {
    let files = load_template();
    let (_d, ws) = temp_dir(&[]);
    let order: Vec<String> = files.keys().filter(|k| k.as_str() != "package.json").cloned().collect();

    struct FailFifthFs {
        ws: PathBuf,
        second_file: String,
        calls: AtomicUsize,
    }
    impl PageFileFs for FailFifthFs {
        fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 5 {
                fs::write(self.ws.join("design-app").join(&self.second_file), "changed meanwhile\n").unwrap();
                return Err(PageFsError::with_code("ENOSPC"));
            }
            create_page_file(file, bytes, mode, None)
        }
    }

    let custom = FailFifthFs { ws: ws.clone(), second_file: order[1].clone(), calls: AtomicUsize::new(0) };
    let signal = CancellationToken::new();
    let result = write_mock_app(
        &ws,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: Some(&custom),
            after_folder: None,
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    let mut first_four = order[..4].to_vec();
    first_four.sort();
    assert_eq!(result, MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: first_four.clone() });
    assert_eq!(list_all(&ws.join("design-app"), ""), first_four);
    assert_eq!(fs::read_to_string(ws.join("design-app").join(&order[1])).unwrap(), "changed meanwhile\n");
    assert!(!exists(&ws.join("design-app/package.json")));
    assert!(!exists(&ws.join(".aiden/canvas.json")));
}

/// ts: a file emptied and left where a failed write made it is named in kept, as it is still on disk
#[tokio::test]
async fn file_emptied_by_failed_write_is_named_in_kept() {
    let files = load_template();
    let (_d, ws) = temp_dir(&[]);
    let order: Vec<String> = files.keys().filter(|k| k.as_str() != "package.json").cloned().collect();

    struct EmptyThirdFs {
        calls: AtomicUsize,
    }
    impl PageFileFs for EmptyThirdFs {
        fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 3 {
                create_page_file(file, &[], mode, None)?;
                return Err(PageFsError::with_code("ENOSPC").left_empty());
            }
            create_page_file(file, bytes, mode, None)
        }
    }

    let custom = EmptyThirdFs { calls: AtomicUsize::new(0) };
    let signal = CancellationToken::new();
    let result = write_mock_app(
        &ws,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: Some(&custom),
            after_folder: None,
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    let mut expected = order[..3].to_vec();
    expected.sort();
    let on_disk = list_all(&ws.join("design-app"), "");
    assert_eq!(on_disk, expected);
    assert_eq!(result, MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: on_disk });
    assert_eq!(fs::read(ws.join("design-app").join(&order[2])).unwrap().len(), 0);
}

/// ts: a failed write never follows a link swapped in for a written file
#[tokio::test]
async fn failed_write_never_follows_link_swapped_for_written_file() {
    let files = load_template();
    let (_do, outside) = temp_dir(&[("secret.txt", "outside\n")]);
    let (_dw, ws) = temp_dir(&[]);
    let order: Vec<String> = files.keys().filter(|k| k.as_str() != "package.json").cloned().collect();

    struct SwapFourthFs {
        ws: PathBuf,
        outside_secret: PathBuf,
        first_file: String,
        calls: AtomicUsize,
    }
    impl PageFileFs for SwapFourthFs {
        fn write_file(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), PageFsError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 4 {
                let target = self.ws.join("design-app").join(&self.first_file);
                fs::remove_file(&target).unwrap();
                symlink(&self.outside_secret, &target).unwrap();
                return Err(PageFsError::with_code("EIO"));
            }
            create_page_file(file, bytes, mode, None)
        }
    }

    let custom = SwapFourthFs {
        ws: ws.clone(),
        outside_secret: outside.join("secret.txt"),
        first_file: order[0].clone(),
        calls: AtomicUsize::new(0),
    };
    let signal = CancellationToken::new();
    let result = write_mock_app(
        &ws,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: Some(&custom),
            after_folder: None,
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    let mut first_three = order[..3].to_vec();
    first_three.sort();
    assert_eq!(result, MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: first_three });
    assert!(fs::symlink_metadata(ws.join("design-app").join(&order[0])).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(outside.join("secret.txt")).unwrap(), "outside\n");
}

/// ts: verification fails when a written file changed before it was checked
#[tokio::test]
async fn verification_fails_when_written_file_changed_before_checked() {
    let files = load_template();
    let (_d, ws) = temp_dir(&[]);
    let ws_clone = ws.clone();
    let mut hook = || {
        fs::write(ws_clone.join("design-app/vite.config.js"), "export default {};\n").unwrap();
    };
    let signal = CancellationToken::new();
    let result = write_mock_app(
        &ws,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: None,
            after_folder: None,
            before_verify: Some(&mut hook),
            save_config: None,
        },
    )
    .await
    .unwrap();
    let expected_keys: Vec<String> = files.keys().cloned().collect();
    assert_eq!(result, MockWriteResult::Err { step: MockWriteFailureStep::Verify, kept: expected_keys.clone() });
    assert_eq!(list_all(&ws.join("design-app"), ""), expected_keys);
    assert_eq!(fs::read_to_string(ws.join("design-app/vite.config.js")).unwrap(), "export default {};\n");
    assert!(!exists(&ws.join(".aiden/canvas.json")));
}

/// ts: a folder-path change mid-write stops before any file, leaving only the folders made
#[tokio::test]
async fn folder_path_change_mid_write_stops_before_any_file() {
    let files = load_template();
    let (_d, ws) = temp_dir(&[]);
    let signal = CancellationToken::new();
    let sig_clone = signal.clone();
    let mut hook = |rel: &str| {
        if rel == "design-app/src/aiden" {
            sig_clone.cancel();
        }
    };
    let result = write_mock_app(
        &ws,
        "design-app",
        &files,
        WriteMockAppOptions {
            signal: &signal,
            fs: None,
            after_folder: Some(&mut hook),
            before_verify: None,
            save_config: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(result, MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: vec![] });
    assert!(list_all(&ws.join("design-app"), "").is_empty());
}

/// ts: a canvas.json that can't be saved leaves the design app in place
#[tokio::test]
async fn canvas_json_that_cant_be_saved_leaves_design_app_in_place() {
    let (_d, ws) = temp_dir(&[]);
    let signal = CancellationToken::new();
    let fail_save =
        |_: &Path, _: &str, _: &str| -> Result<SaveCanvasConfigOutcome, String> { Err("refused".to_owned()) };
    let result = write_mock_app(
        &ws,
        "design-app",
        &load_template(),
        WriteMockAppOptions {
            signal: &signal,
            fs: None,
            after_folder: None,
            before_verify: None,
            save_config: Some(&fail_save),
        },
    )
    .await
    .unwrap();
    assert!(matches!(result, MockWriteResult::Ok { canvas_config: CanvasConfigSaveStatus::NotSaved, .. }));
    assert!(exists(&ws.join("design-app/package.json")));
}

/// ts: the template is read bounded
#[test]
fn the_template_is_read_bounded() {
    let files = load_template();
    assert!(files.len() > 10 && files.len() <= 64);
    assert!(
        files.contains_key("package.json")
            && files.contains_key(".npmrc")
            && files.contains_key("src/aiden/route-path.ts")
    );

    let (_dl, linked) = temp_dir(&[("package.json", "{}")]);
    symlink(linked.join("package.json"), linked.join("alias.json")).unwrap();
    assert_eq!(read_template(&linked, TEMPLATE_LIMITS), ReadTemplateResult::TemplateProblem);

    let big_str = "x".repeat(2 * 1024 * 1024);
    let (_db, big) = temp_dir(&[("package.json", "{}"), ("big.bin", &big_str)]);
    assert_eq!(read_template(&big, TEMPLATE_LIMITS), ReadTemplateResult::TemplateProblem);

    let mut many_pairs: Vec<(String, String)> = vec![("package.json".to_owned(), "{}".to_owned())];
    for idx in 0..64 {
        many_pairs.push((format!("f{idx}.txt"), String::new()));
    }
    let many_refs: Vec<(&str, &str)> = many_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (_dm, many) = temp_dir(&many_refs);
    assert_eq!(read_template(&many, TEMPLATE_LIMITS), ReadTemplateResult::TemplateProblem);

    let chunk = "x".repeat(250 * 1024);
    let (_dt, total) = temp_dir(&[
        ("package.json", "{}"),
        ("f0.txt", &chunk),
        ("f1.txt", &chunk),
        ("f2.txt", &chunk),
        ("f3.txt", &chunk),
        ("f4.txt", &chunk),
    ]);
    assert_eq!(read_template(&total, TEMPLATE_LIMITS), ReadTemplateResult::TemplateProblem);
    assert_eq!(read_template(&big.join("missing"), TEMPLATE_LIMITS), ReadTemplateResult::TemplateProblem);
}

/// ts: folder states: missing, a design app, or taken; never through a link
#[test]
fn folder_states_missing_mock_or_taken_never_through_link() {
    let (_do, outside) = temp_dir(&[("package.json", r#"{"aiden":{"designApp":1}}"#)]);
    let (_dw, ws) = temp_dir(&[
        ("design-app/package.json", r#"{"name":"x"}"#),
        ("design-app-2/package.json", r#"{"aiden":{"designApp":1}}"#),
        ("design-app-4", "a file"),
    ]);
    symlink(&outside, ws.join("design-app-3")).unwrap();
    let states = mock_folder_states(&ws);
    for folder in MOCK_FOLDERS {
        let expected = match folder {
            "design-app" | "design-app-3" | "design-app-4" => MockFolderState::Taken,
            "design-app-2" => MockFolderState::Mock,
            _ => MockFolderState::Missing,
        };
        assert_eq!(states.get(folder), Some(&expected), "{folder}");
    }
    let inputs = read_mock_inputs(&ws);
    assert_eq!(inputs.config, None);
    assert_eq!(inputs.patterns, WorkspacePatterns::default());

    fs::write(ws.join("package.json"), r#"{"workspaces":["packages/*","!packages/old"]}"#).unwrap();
    fs::create_dir(ws.join(".aiden")).unwrap();
    fs::write(ws.join(".aiden/canvas.json"), r#"{"version":9}"#).unwrap();
    let again = read_mock_inputs(&ws);
    assert_eq!(
        again.patterns,
        WorkspacePatterns { include: vec!["packages/*".to_owned()], exclude: vec!["packages/old".to_owned()] }
    );
    assert!(matches!(again.config, Some(CanvasConfigInspection::UnsupportedVersion { .. })));
}

/// ts: the drafted DESIGN.md replaces the starter when the project has tokens, and theme.css is its css-vars export
#[tokio::test]
async fn drafted_design_md_replaces_starter_when_project_has_tokens() {
    let (_d, ws) = temp_dir(&[("package.json", "{}"), ("src/index.css", STYLES)]);
    let reader = real_reader();
    let draft = draft_mock_design_md(&ws, ".", &reader, None).await;
    let MockDesignMd::Drafted { ref design_md, ref theme_css, ref style_sources } = draft else {
        panic!("expected drafted, got {draft:?}");
    };
    assert_eq!(style_sources, &vec!["src/index.css".to_owned()]);
    let md_str = std::str::from_utf8(design_md).unwrap();
    let css_str = std::str::from_utf8(theme_css).unwrap();
    let lint = reader.lint_content(md_str, None).await.unwrap();
    match lint {
        DesignMdContentState::Ok(payload) => {
            assert_eq!(payload.summary.errors, 0);
            assert_eq!(payload.summary.warnings, 0);
        }
        other => panic!("expected clean lint, got {other:?}"),
    }
    let exported = reader.export_content(md_str, DesignMdExportFormat::CssVars, None).await.unwrap();
    assert_eq!(exported, DesignMdContentExportState::Ok { text: css_str.to_owned() });
    assert!(css_str.to_ascii_lowercase().contains("#1a1c1e"));

    let cfg = first_mock_config(
        &ws,
        FirstMockConfigInput { kind: DesignMockKind::Starter, source: None, shell: None, react_native: false },
        None,
    );
    let files = mock_files(&load_template(), &cfg, &draft);
    let signal = CancellationToken::new();
    write_mock_app(&ws, "design-app", &files, default_opts(&signal)).await.unwrap();
    assert_eq!(fs::read_to_string(ws.join("design-app/DESIGN.md")).unwrap(), md_str);
}

/// ts: a project with no tokens keeps the starter pair
#[tokio::test]
async fn project_with_no_tokens_keeps_starter_pair() {
    let (_d, ws) = temp_dir(&[("package.json", "{}"), ("src/App.tsx", "export default () => null;\n")]);
    let reader = real_reader();
    let draft = draft_mock_design_md(&ws, ".", &reader, None).await;
    assert_eq!(draft, MockDesignMd::Starter { style_sources: vec![], reason: MockDesignMdStarterReason::NoTokens });
    let starter = load_template();
    let cfg = first_mock_config(
        &ws,
        FirstMockConfigInput { kind: DesignMockKind::Starter, source: None, shell: None, react_native: false },
        None,
    );
    let files = mock_files(&starter, &cfg, &draft);
    assert_eq!(files.get("DESIGN.md"), starter.get("DESIGN.md"));
    assert_eq!(files.get("src/theme.css"), starter.get("src/theme.css"));
}

/// ts: a worker that times out keeps the starter pair and says why
#[tokio::test]
async fn worker_that_times_out_keeps_starter_pair_and_says_why() {
    let (_d, ws) = temp_dir(&[("src/index.css", STYLES)]);
    struct TimeoutReader;
    impl DesignMdContentReader for TimeoutReader {
        fn lint_content(
            &self,
            _content: String,
            _signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentState, String>> {
            Box::pin(async { Ok(DesignMdContentState::Failed { status: LintFailureStatus::TimedOut }) })
        }
        fn export_content(
            &self,
            _content: String,
            _format: DesignMdExportFormat,
            _signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentExportState, String>> {
            panic!("no export after a failed lint");
        }
    }
    assert_eq!(
        draft_mock_design_md(&ws, ".", &TimeoutReader, None).await,
        MockDesignMd::Starter {
            style_sources: vec!["src/index.css".to_owned()],
            reason: MockDesignMdStarterReason::Timeout,
        }
    );
}

/// ts: a draft whose export fails writes neither drafted file
#[tokio::test]
async fn draft_whose_export_fails_writes_neither_drafted_file() {
    let (_d, ws) = temp_dir(&[("src/index.css", STYLES)]);
    struct FailExportReader(RealDesignMdReader);
    impl DesignMdContentReader for FailExportReader {
        fn lint_content(
            &self,
            content: String,
            signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentState, String>> {
            DesignMdContentReader::lint_content(&self.0, content, signal)
        }
        fn export_content(
            &self,
            _content: String,
            _format: DesignMdExportFormat,
            _signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentExportState, String>> {
            Box::pin(async { Ok(DesignMdContentExportState::Error { errors: vec!["export failed".to_owned()] }) })
        }
    }
    let fail_reader = FailExportReader(real_reader());
    let draft = draft_mock_design_md(&ws, ".", &fail_reader, None).await;
    assert_eq!(
        draft,
        MockDesignMd::Starter {
            style_sources: vec!["src/index.css".to_owned()],
            reason: MockDesignMdStarterReason::Export,
        }
    );
    let starter = load_template();
    let cfg = first_mock_config(
        &ws,
        FirstMockConfigInput { kind: DesignMockKind::Starter, source: None, shell: None, react_native: false },
        None,
    );
    let files = mock_files(&starter, &cfg, &draft);
    assert_eq!(files.get("DESIGN.md"), starter.get("DESIGN.md"));
    assert_eq!(files.get("src/theme.css"), starter.get("src/theme.css"));

    struct EmptyExportReader(RealDesignMdReader);
    impl DesignMdContentReader for EmptyExportReader {
        fn lint_content(
            &self,
            content: String,
            signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentState, String>> {
            DesignMdContentReader::lint_content(&self.0, content, signal)
        }
        fn export_content(
            &self,
            _content: String,
            _format: DesignMdExportFormat,
            _signal: Option<aiden_design_canvas::design_md::support::CancellationToken>,
        ) -> BoxFuture<'static, Result<DesignMdContentExportState, String>> {
            Box::pin(async { Ok(DesignMdContentExportState::Ok { text: "  \n".to_owned() }) })
        }
    }
    let empty_reader = EmptyExportReader(real_reader());
    assert!(matches!(draft_mock_design_md(&ws, ".", &empty_reader, None).await, MockDesignMd::Starter { .. }));
}

/// ts: a draft source that is a link out of the workspace is refused
#[tokio::test]
async fn draft_source_that_is_a_link_out_of_workspace_is_refused() {
    let (_do, outside) = temp_dir(&[("src/index.css", STYLES)]);
    let (_dw, ws) = temp_dir(&[]);
    symlink(&outside, ws.join("desk")).unwrap();
    let reader = real_reader();
    assert_eq!(
        draft_mock_design_md(&ws, "desk", &reader, None).await,
        MockDesignMd::Starter { style_sources: vec![], reason: MockDesignMdStarterReason::Unavailable }
    );
}

/// ts: a packaged build ignores AIDEN_E2E_DESIGN_APP_NODE_MODULES
#[test]
fn packaged_build_ignores_e2e_design_app_node_modules() {
    let mut env = HashMap::new();
    env.insert("AIDEN_E2E_DESIGN_APP_NODE_MODULES".to_owned(), "/repo/node_modules".to_owned());
    assert_eq!(e2e_design_app_node_modules(true, &env), None);
    assert_eq!(e2e_design_app_node_modules(false, &env).as_deref(), Some("/repo/node_modules"));
    let mut rel_env = HashMap::new();
    rel_env.insert("AIDEN_E2E_DESIGN_APP_NODE_MODULES".to_owned(), "relative/node_modules".to_owned());
    assert_eq!(e2e_design_app_node_modules(false, &rel_env), None);
    assert_eq!(e2e_design_app_node_modules(false, &HashMap::new()), None);

    let (_dm, modules) = temp_dir(&[("vite/package.json", "{}")]);
    let (_dw, ws) = temp_dir(&[("design-app/package.json", "{}")]);
    link_design_app_node_modules(&ws, "design-app", &modules).unwrap();
    assert!(fs::symlink_metadata(ws.join("design-app/node_modules")).unwrap().file_type().is_symlink());
    assert!(link_design_app_node_modules(&ws, "design-app", &modules).is_err());
    assert!(link_design_app_node_modules(&ws, "src", &modules).is_err());
}
