//! port-of: main/services/design-canvas/canvas-config.test.ts

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_design_canvas::canvas_store::{
    AppKind, AttachRoot, CANVAS_CONFIG_MAX_BYTES, CANVAS_CONFIG_PATH, CanvasConfig, CanvasConfigApp,
    CanvasConfigInspection, CanvasConfigText, DetectedApp, SaveCanvasConfigChoice, SaveCanvasConfigOutcome,
    WebAppDetection, attach_roots, configured_roots, described_roots, inspect_canvas_config,
    is_safe_workspace_relative_path, parse_canvas_config, parse_canvas_config_object, read_canvas_config,
    read_canvas_config_text, save_canvas_config_app,
};
use aiden_json::{Value, json};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;

fn detected(apps: &[(&str, AppKind)]) -> WebAppDetection {
    WebAppDetection {
        truncated: false,
        apps: apps.iter().map(|&(root, kind)| DetectedApp { root: root.to_owned(), kind }).collect(),
    }
}

fn app(root: &str) -> CanvasConfigApp {
    CanvasConfigApp {
        root: root.to_owned(),
        script: None,
        design_md: None,
        url: None,
        url_refused: None,
        routes: None,
        params: None,
    }
}

fn app_script(root: &str, script: &str) -> CanvasConfigApp {
    CanvasConfigApp { script: Some(script.to_owned()), ..app(root) }
}

fn config(apps: Vec<CanvasConfigApp>) -> CanvasConfig {
    CanvasConfig { version: 1, apps }
}

fn write_config(root: &Path, text: &str) {
    std::fs::create_dir_all(root.join(".aiden")).unwrap();
    std::fs::write(root.join(CANVAS_CONFIG_PATH), text).unwrap();
}

fn read_json(root: &Path) -> Value {
    aiden_json::parse(&std::fs::read_to_string(root.join(CANVAS_CONFIG_PATH)).unwrap()).unwrap()
}

fn config_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let real = std::fs::canonicalize(dir.path()).unwrap();
    (dir, real)
}

/// ts: a config lists its apps with root, script and designMd
#[test]
fn config_lists_apps_with_root_script_and_design_md() {
    assert_eq!(CANVAS_CONFIG_PATH, ".aiden/canvas.json");
    let text = aiden_json::to_string(&json!({
        "apps": [
            { "root": "web", "script": "dev", "designMd": "web/design/DESIGN.md" },
            { "root": "." }
        ]
    }));
    assert_eq!(
        parse_canvas_config(&text),
        Some(config(vec![
            CanvasConfigApp { design_md: Some("web/design/DESIGN.md".to_owned()), ..app_script("web", "dev") },
            app("."),
        ])),
    );
}

/// ts: a missing version or version 1 is understood, and any other version isn't
#[test]
fn missing_or_v1_understood_and_other_versions_rejected() {
    for text in [r#"{"apps":[{"root":"web"}]}"#, r#"{"version":1,"apps":[{"root":"web"}]}"#] {
        assert!(matches!(inspect_canvas_config(text), CanvasConfigInspection::Ok { .. }), "{text}");
        assert_eq!(parse_canvas_config(text), Some(config(vec![app("web")])));
    }
    for ver in [json!(2), json!(0), json!("1"), json!(1.5), json!(null), json!(true)] {
        let raw = json!({ "version": ver, "apps": [{ "root": "web" }] });
        let text = aiden_json::to_string(&raw);
        match inspect_canvas_config(&text) {
            CanvasConfigInspection::UnsupportedVersion { raw: found } => {
                assert_eq!(Value::Object(found), raw);
            }
            other => panic!("expected UnsupportedVersion for {text}, got {other:?}"),
        }
        assert_eq!(parse_canvas_config(&text), None, "{text}");
    }
    assert_eq!(inspect_canvas_config("{not json"), CanvasConfigInspection::Invalid);
    assert_eq!(inspect_canvas_config("[1]"), CanvasConfigInspection::Invalid);
}

/// ts: configured roots are only the scripted entries detection sees as web apps, in file order
#[test]
fn configured_roots_are_scripted_web_apps_in_file_order() {
    let cfg = config(vec![
        app_script("b", "dev"),
        app_script("docs", "dev"),
        app_script("a", "start"),
        app("c"),
        app_script("b", "dev"),
    ]);
    let det =
        detected(&[("a", AppKind::Web), ("b", AppKind::Web), ("c", AppKind::Web), ("docs", AppKind::ReactNonweb)]);
    assert_eq!(configured_roots(Some(&cfg), &det), vec!["b", "a"]);
    assert_eq!(
        configured_roots(Some(&config(vec![app_script("old", "dev")])), &detected(&[("site", AppKind::Web)])),
        Vec::<String>::new(),
    );
    assert_eq!(configured_roots(Some(&config(vec![])), &detected(&[("site", AppKind::Web)])), Vec::<String>::new());
    assert_eq!(configured_roots(None, &detected(&[("site", AppKind::Web)])), Vec::<String>::new());
}

/// ts: described roots are scripted entries that detection also sees as web apps, else detection
#[test]
fn described_roots_prefers_configured_else_detection() {
    assert_eq!(
        described_roots(
            Some(&config(vec![app_script("web", "dev"), app_script("docs", "dev")])),
            &detected(&[("web", AppKind::Web), ("docs", AppKind::ReactNonweb)]),
        ),
        vec!["web"],
    );
    assert_eq!(
        described_roots(Some(&config(vec![app_script("old", "dev")])), &detected(&[("site", AppKind::Web)])),
        vec!["site"],
    );
    assert_eq!(
        described_roots(Some(&config(vec![app("a")])), &detected(&[("b", AppKind::Web), ("a", AppKind::Web)]),),
        vec!["b", "a"],
    );
    assert_eq!(described_roots(Some(&config(vec![])), &detected(&[("mobile", AppKind::ReactNonweb)])), vec!["."]);
    assert_eq!(described_roots(Some(&config(vec![])), &detected(&[])), vec!["."]);
    assert_eq!(
        described_roots(
            Some(&config(vec![app_script("b", "dev"), app_script("a", "start"), app_script("b", "dev")])),
            &detected(&[("a", AppKind::Web), ("b", AppKind::Web)]),
        ),
        vec!["b", "a"],
    );
    assert_eq!(described_roots(None, &detected(&[("site", AppKind::Web)])), vec!["site"]);
    assert_eq!(described_roots(None, &detected(&[("a", AppKind::Web), ("b", AppKind::Web)])), vec!["a", "b"]);
}

/// ts: fields DM doesn't know are ignored by the parser but kept in the raw object
#[test]
fn unknown_fields_ignored_by_parser_but_kept_in_raw_object() {
    let raw = json!({
        "future": 1,
        "apps": [{ "root": "web", "script": "dev", "routes": ["/"], "params": { "id": "1" }, "url": "http://localhost:3000", "mock": true }]
    });
    let text = aiden_json::to_string(&raw);
    assert_eq!(Value::Object(parse_canvas_config_object(&text).unwrap()), raw);
    assert_eq!(
        parse_canvas_config(&text),
        Some(config(vec![CanvasConfigApp {
            url: Some("http://localhost:3000".to_owned()),
            routes: Some(vec!["/".to_owned()]),
            ..app_script("web", "dev")
        }])),
    );
    match inspect_canvas_config(&text) {
        CanvasConfigInspection::Ok { raw: found, .. } => assert_eq!(Value::Object(found), raw),
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: a root of exactly "." is allowed, and other "." segments aren't
#[test]
fn root_dot_allowed_and_other_dot_segments_refused() {
    assert!(is_safe_workspace_relative_path(".", None));
    assert!(is_safe_workspace_relative_path("apps/web", None));
    for value in ["./web", "web/.", "a/./b"] {
        assert!(!is_safe_workspace_relative_path(value, None), "{value}");
    }
}

/// ts: unsafe paths are dropped
#[test]
fn unsafe_paths_are_dropped() {
    let long_201 = "a".repeat(201);
    let long_200 = "a".repeat(200);
    for value in ["/abs", "..", "a/../b", "a//b", "my app", "x\"y", "a\u{0007}b", &long_201, "", "web/"] {
        assert!(!is_safe_workspace_relative_path(value, None), "{value:?}");
    }
    assert!(is_safe_workspace_relative_path(&long_200, None));
    assert!(is_safe_workspace_relative_path("web/DESIGN.md", Some(".md")));
    assert!(!is_safe_workspace_relative_path("web/DESIGN.txt", Some(".md")));
    assert!(!is_safe_workspace_relative_path(".", Some(".md")));

    let long_script = "s".repeat(101);
    let parsed = parse_canvas_config(&aiden_json::to_string(&json!({
        "apps": [
            { "root": "../outside", "script": "dev" },
            { "root": "/abs" },
            { "root": "web", "script": "-x", "designMd": "web/DESIGN.txt" },
            { "root": "site", "script": long_script, "designMd": "." },
            { "root": "docs", "script": 7, "designMd": 7 },
            { "root": 7 },
            "web"
        ]
    })));
    assert_eq!(parsed, Some(config(vec![app("web"), app("site"), app("docs")])));
}

/// ts: bad JSON, an array, or apps that isn't an array gives no apps
#[test]
fn bad_json_array_or_non_array_apps_gives_no_apps() {
    assert_eq!(parse_canvas_config("{"), None);
    assert_eq!(parse_canvas_config("[]"), None);
    assert_eq!(parse_canvas_config_object("[]"), None);
    assert_eq!(parse_canvas_config(r#"{"apps":{"root":"web"}}"#), Some(config(vec![])));
    assert_eq!(parse_canvas_config("\u{FEFF}{\"apps\":[{\"root\":\"web\"}]}"), Some(config(vec![app("web")])));

    let many_apps: Vec<Value> = (0..40).map(|i| json!({ "root": format!("app{i}") })).collect();
    let many = aiden_json::to_string(&json!({ "apps": many_apps }));
    let kept: Vec<String> = parse_canvas_config(&many).unwrap().apps.into_iter().map(|a| a.root).collect();
    assert_eq!(kept.len(), 32);
    assert_eq!(kept[0], "app0");
    assert_eq!(kept[31], "app31");
}

/// ts: the reader says why it refused a symlinked, oversized, folder or FIFO config, without hanging
#[test]
fn reader_reports_refusal_reasons_without_hanging() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Missing);
    std::fs::create_dir(root.join(".aiden")).unwrap();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Missing);

    let elsewhere = root.join("elsewhere.json");
    std::fs::write(&elsewhere, r#"{"apps":[{"root":"web"}]}"#).unwrap();
    symlink(&elsewhere, root.join(CANVAS_CONFIG_PATH)).unwrap();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Link);
    std::fs::remove_file(root.join(CANVAS_CONFIG_PATH)).unwrap();

    let huge = aiden_json::to_string(&json!({ "apps": [{ "root": "x".repeat(CANVAS_CONFIG_MAX_BYTES) }] }));
    write_config(root, &huge);
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::TooLarge);
    std::fs::remove_file(root.join(CANVAS_CONFIG_PATH)).unwrap();

    std::fs::create_dir(root.join(CANVAS_CONFIG_PATH)).unwrap();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Unreadable);
    std::fs::remove_dir_all(root.join(CANVAS_CONFIG_PATH)).unwrap();

    let status = Command::new("mkfifo").arg(root.join(CANVAS_CONFIG_PATH)).status().unwrap();
    assert!(status.success());
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Unreadable);
    std::fs::remove_file(root.join(CANVAS_CONFIG_PATH)).unwrap();

    write_config(root, r#"{"apps":[]}"#);
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Ok { text: r#"{"apps":[]}"#.to_owned() });

    let outside = tempfile::tempdir().unwrap();
    write_config(outside.path(), r#"{"apps":[{"root":"web"}]}"#);
    std::fs::remove_dir_all(root.join(".aiden")).unwrap();
    symlink(outside.path().join(".aiden"), root.join(".aiden")).unwrap();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Link);
    assert_eq!(read_canvas_config(root), None);

    std::fs::remove_file(root.join(".aiden")).unwrap();
    std::fs::write(root.join(".aiden"), "not a folder").unwrap();
    assert_eq!(read_canvas_config_text(root), CanvasConfigText::Unreadable);
}

/// ts: a missing config is null, and a present one is read
#[test]
fn missing_config_is_null_and_present_one_is_read() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_canvas_config(dir.path()), None);
    write_config(dir.path(), r#"{"version":1,"apps":[{"root":"web","script":"dev"}]}"#);
    assert_eq!(read_canvas_config(dir.path()), Some(config(vec![app_script("web", "dev")])));
}

/// ts: saveCanvasConfigApp creates .aiden/ and canvas.json in an empty workspace, with version 1
#[tokio::test]
async fn save_canvas_config_app_creates_aiden_and_canvas_json_v1() {
    let (_dir, root) = config_root();
    let res =
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: "apps/web".into(), script: "dev".into() }, None)
            .await
            .unwrap();
    assert_eq!(res, SaveCanvasConfigOutcome::Saved);
    assert_eq!(read_json(&root), json!({ "version": 1, "apps": [{ "root": "apps/web", "script": "dev" }] }));
    assert_eq!(read_canvas_config(&root), Some(config(vec![app_script("apps/web", "dev")])));
}

/// ts: saveCanvasConfigApp merges script into the matching entry, keeping designMd, routes, params, unknown keys and other entries
#[tokio::test]
async fn save_canvas_config_app_merges_script_keeping_all_other_fields() {
    let (_dir, root) = config_root();
    let before = json!({
        "version": 1,
        "note": { "keep": true },
        "apps": [
            { "root": "apps/site", "script": "start", "routes": ["/"] },
            { "root": "apps/web", "designMd": "apps/web/DESIGN.md", "routes": ["/", "/pricing"], "params": { "id": "1" }, "future": [1, 2] },
            "not an entry"
        ]
    });
    write_config(&root, &aiden_json::to_string_indent(&before, "  "));
    assert_eq!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: "apps/web".into(), script: "dev".into() }, None)
            .await
            .unwrap(),
        SaveCanvasConfigOutcome::Saved,
    );
    let expected = json!({
        "version": 1,
        "note": { "keep": true },
        "apps": [
            { "root": "apps/site", "script": "start", "routes": ["/"] },
            { "root": "apps/web", "designMd": "apps/web/DESIGN.md", "routes": ["/", "/pricing"], "params": { "id": "1" }, "future": [1, 2], "script": "dev" },
            "not an entry"
        ]
    });
    assert_eq!(read_json(&root), expected);
}

/// ts: saveCanvasConfigApp appends a new entry for a new root
#[tokio::test]
async fn save_canvas_config_app_appends_entry_for_new_root() {
    let (_dir, root) = config_root();
    write_config(
        &root,
        &aiden_json::to_string(&json!({ "version": 1, "apps": [{ "root": "apps/site", "script": "start" }] })),
    );
    save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: "apps/web".into(), script: "dev".into() }, None)
        .await
        .unwrap();
    assert_eq!(
        read_json(&root).as_object().unwrap().get("apps").unwrap(),
        &json!([{ "root": "apps/site", "script": "start" }, { "root": "apps/web", "script": "dev" }]),
    );
}

/// ts: a file without version is known and keeps having no version field
#[tokio::test]
async fn file_without_version_keeps_having_no_version_field() {
    let (_dir, root) = config_root();
    write_config(&root, &aiden_json::to_string(&json!({ "apps": [{ "root": ".", "designMd": "DESIGN.md" }] })));
    assert_eq!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() }, None)
            .await
            .unwrap(),
        SaveCanvasConfigOutcome::Saved,
    );
    assert_eq!(read_json(&root), json!({ "apps": [{ "root": ".", "designMd": "DESIGN.md", "script": "dev" }] }));
}

/// ts: saveCanvasConfigApp refuses version 2 and version "1" and leaves the file unchanged
#[tokio::test]
async fn save_canvas_config_app_refuses_unsupported_versions_unchanged() {
    for ver in [json!(2), json!("1")] {
        let (_dir, root) = config_root();
        let text = aiden_json::to_string(&json!({ "version": ver, "apps": [] }));
        write_config(&root, &text);
        assert_eq!(
            save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() }, None)
                .await
                .unwrap(),
            SaveCanvasConfigOutcome::UnknownVersion,
        );
        assert_eq!(std::fs::read_to_string(root.join(CANVAS_CONFIG_PATH)).unwrap(), text);
    }
}

/// ts: saveCanvasConfigApp never writes through a symlinked .aiden or canvas.json
#[tokio::test]
async fn save_canvas_config_app_never_writes_through_symlink() {
    let (_dir, root) = config_root();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/canvas.json"), "{}").unwrap();
    symlink(root.join("real"), root.join(".aiden")).unwrap();
    assert!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() }, None)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(root.join("real/canvas.json")).unwrap(), "{}");

    std::fs::remove_file(root.join(".aiden")).unwrap();
    std::fs::create_dir(root.join(".aiden")).unwrap();
    symlink(root.join("real/canvas.json"), root.join(CANVAS_CONFIG_PATH)).unwrap();
    assert!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() }, None)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(root.join("real/canvas.json")).unwrap(), "{}");
}

/// ts: a file changed between read and write is not overwritten
#[tokio::test]
async fn file_changed_between_read_and_write_not_overwritten() {
    let (_dir, root) = config_root();
    write_config(&root, &aiden_json::to_string(&json!({ "version": 1, "apps": [] })));
    let root_c = root.clone();
    let err = save_canvas_config_app(
        &root,
        &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() },
        Some(Box::new(move || {
            Box::pin(async move {
                std::fs::write(
                    root_c.join(CANVAS_CONFIG_PATH),
                    aiden_json::to_string(&json!({ "version": 1, "apps": [{ "root": "apps/x", "script": "x" }] })),
                )
                .unwrap();
            })
        })),
    )
    .await
    .unwrap_err();
    assert!(err.contains("changed"), "expected changed error, got: {err}");
    assert_eq!(
        read_json(&root).as_object().unwrap().get("apps").unwrap(),
        &json!([{ "root": "apps/x", "script": "x" }]),
    );
}

/// ts: root "." round-trips
#[tokio::test]
async fn root_dot_round_trips() {
    let (_dir, root) = config_root();
    save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "dev".into() }, None)
        .await
        .unwrap();
    save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: ".".into(), script: "start".into() }, None)
        .await
        .unwrap();
    assert_eq!(read_canvas_config(&root), Some(config(vec![app_script(".", "start")])));
}

/// ts: 2c: apps[].url is read as display text, and a url that isn't a loopback origin is refused
#[test]
fn url_read_as_display_text_and_non_loopback_refused() {
    let parsed = parse_canvas_config(&aiden_json::to_string(&json!({
        "apps": [
            { "root": "docs", "url": "http://localhost:4321/" },
            { "root": "site", "url": "http://192.168.1.10:3000", "script": "dev" },
            { "root": "web", "script": "dev" }
        ]
    })))
    .unwrap();
    assert_eq!(
        parsed.apps,
        vec![
            CanvasConfigApp { url: Some("http://localhost:4321".to_owned()), ..app("docs") },
            CanvasConfigApp { url_refused: Some(true), ..app_script("site", "dev") },
            app_script("web", "dev"),
        ],
    );
    assert_eq!(
        attach_roots(Some(&parsed)),
        vec![
            AttachRoot { root: "docs".to_owned(), url: Some("http://localhost:4321".to_owned()), refused: false },
            AttachRoot { root: "site".to_owned(), url: None, refused: true },
        ],
    );
    assert_eq!(attach_roots(None), Vec::<AttachRoot>::new());
}

/// ts: 2c: configuredRoots and describedRoots ignore url
#[test]
fn configured_and_described_roots_ignore_url() {
    let with_url = config(vec![
        CanvasConfigApp { url: Some("http://localhost:3000".to_owned()), ..app_script("web", "dev") },
        CanvasConfigApp { url: Some("http://localhost:4321".to_owned()), ..app("docs") },
    ]);
    let without = config(vec![app_script("web", "dev"), app("docs")]);
    let found = detected(&[("web", AppKind::Web), ("docs", AppKind::Web)]);
    assert_eq!(configured_roots(Some(&with_url), &found), configured_roots(Some(&without), &found));
    assert_eq!(described_roots(Some(&with_url), &found), described_roots(Some(&without), &found));
}

/// ts: 2c: saveCanvasConfigApp keeps a url and a refused url byte-for-byte
#[tokio::test]
async fn save_canvas_config_app_keeps_url_and_refused_url_byte_for_byte() {
    let (_dir, root) = config_root();
    let before = json!({
        "version": 1,
        "apps": [
            { "root": "docs", "url": "http://localhost:4321/" },
            { "root": "site", "url": "https://example.com" }
        ]
    });
    write_config(&root, &aiden_json::to_string_indent(&before, "  "));
    assert_eq!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: "docs".into(), script: "dev".into() }, None)
            .await
            .unwrap(),
        SaveCanvasConfigOutcome::Saved,
    );
    let after = read_json(&root);
    let apps = after.as_object().unwrap().get("apps").unwrap().as_array().unwrap();
    assert_eq!(apps[0].as_object().unwrap().get("url").and_then(Value::as_str), Some("http://localhost:4321/"));
    assert_eq!(apps[1].as_object().unwrap().get("url").and_then(Value::as_str), Some("https://example.com"));
}

/// ts: 3b: the spec's routes and params example parses to those fields
#[test]
fn spec_routes_and_params_example_parses() {
    let text = aiden_json::to_string(&json!({
        "apps": [{
            "root": "web",
            "script": "dev",
            "routes": ["/", "/pricing", "/blog/hello-world"],
            "params": { "/blog/[slug]": ["hello-world"] }
        }]
    }));
    let mut params = IndexMap::new();
    params.insert("/blog/[slug]".to_owned(), vec!["hello-world".to_owned()]);
    assert_eq!(
        parse_canvas_config(&text),
        Some(config(vec![CanvasConfigApp {
            routes: Some(vec!["/".into(), "/pricing".into(), "/blog/hello-world".into()]),
            params: Some(params),
            ..app_script("web", "dev")
        }])),
    );
}

/// ts: 3b: routes with dot segments are dropped, so two entries can't name one URL
#[test]
fn routes_with_dot_segments_are_dropped() {
    let text = aiden_json::to_string(&json!({ "apps": [{ "root": "web", "routes": ["/a/../b", "/..", "/.", "/b"] }] }));
    assert_eq!(parse_canvas_config(&text).unwrap().apps[0].routes, Some(vec!["/b".to_owned()]));
}

/// ts: 3b: bad routes and params are dropped silently and the rest of the app is kept
#[test]
fn bad_routes_and_params_dropped_silently_keeping_rest() {
    let mut routes: Vec<Value> = vec![json!("/"), json!("https://x"), json!("//x"), json!("/a/[b")];
    for i in 0..200 {
        routes.push(json!(format!("/r{i}")));
    }
    let mut blog_vals: Vec<Value> = vec![json!("ok"), json!(".."), json!("a/b"), json!("a\u{202e}b")];
    for i in 0..20 {
        blog_vals.push(json!(format!("v{i}")));
    }
    let text = aiden_json::to_string(&json!({
        "apps": [{
            "root": "web",
            "script": "dev",
            "routes": routes,
            "params": {
                "notapattern": ["x"],
                "/[org]/p/[id]": ["x"],
                "/blog/[slug]": blog_vals,
                "/docs/[...rest]": ["a/b", "a//b"],
                "/about": ["x"]
            }
        }]
    }));
    let app = &parse_canvas_config(&text).unwrap().apps[0];
    assert_eq!(app.script.as_deref(), Some("dev"));
    let parsed_routes = app.routes.as_ref().unwrap();
    assert_eq!(parsed_routes.len(), 197);
    assert_eq!(parsed_routes[0], "/");
    assert!(!parsed_routes.iter().any(|r| r == "/r199"), "past the 200th entry");

    let params = app.params.as_ref().unwrap();
    let mut keys: Vec<&str> = params.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, vec!["/blog/[slug]", "/docs/[...rest]"]);
    let mut expected_blog = vec!["ok".to_owned()];
    for i in 0..16 {
        expected_blog.push(format!("v{i}"));
    }
    assert_eq!(params.get("/blog/[slug]"), Some(&expected_blog));
    assert_eq!(params.get("/docs/[...rest]"), Some(&vec!["a/b".to_owned()]));
}

/// ts: 3b: routes, params and mock survive a saveCanvasConfigApp round trip
#[tokio::test]
async fn routes_params_and_mock_survive_save_round_trip() {
    let (_dir, root) = config_root();
    let entry = json!({
        "root": "web",
        "mock": true,
        "routes": ["/", "/pricing"],
        "params": { "/blog/[slug]": ["hello-world"] }
    });
    write_config(&root, &aiden_json::to_string_indent(&json!({ "version": 1, "apps": [entry] }), "  "));
    assert_eq!(
        save_canvas_config_app(&root, &SaveCanvasConfigChoice { root: "web".into(), script: "dev".into() }, None)
            .await
            .unwrap(),
        SaveCanvasConfigOutcome::Saved,
    );
    assert_eq!(
        read_json(&root),
        json!({
            "version": 1,
            "apps": [{
                "root": "web",
                "mock": true,
                "routes": ["/", "/pricing"],
                "params": { "/blog/[slug]": ["hello-world"] },
                "script": "dev"
            }]
        }),
    );
    let read = read_canvas_config(&root).unwrap();
    assert_eq!(read.apps[0].routes, Some(vec!["/".into(), "/pricing".into()]));
    let mut expected_params = IndexMap::new();
    expected_params.insert("/blog/[slug]".to_owned(), vec!["hello-world".to_owned()]);
    assert_eq!(read.apps[0].params, Some(expected_params));
}

#[test]
fn read_canvas_config_text_decodes_invalid_utf8_lossily() {
    let (_dir, root) = config_root();
    std::fs::create_dir_all(root.join(".aiden")).unwrap();
    let mut raw = br#"{"version":1,"note":"hi X","apps":[{"root":"web","script":"dev"}]}"#.to_vec();
    let pos = raw.iter().position(|&b| b == b'X').unwrap();
    raw[pos] = 0xff;
    std::fs::write(root.join(CANVAS_CONFIG_PATH), &raw).unwrap();

    match read_canvas_config_text(&root) {
        CanvasConfigText::Ok { text } => assert!(text.contains("hi \u{FFFD}")),
        other => panic!("expected Ok with lossy UTF-8 decoding, got {other:?}"),
    }
    let cfg = read_canvas_config(&root).expect("config with invalid UTF-8 in note should still parse");
    assert_eq!(cfg.apps.len(), 1);
    assert_eq!(cfg.apps[0].root, "web");
    assert_eq!(cfg.apps[0].script.as_deref(), Some("dev"));
}
