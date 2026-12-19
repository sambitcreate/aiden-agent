//! port-of: main/services/design-canvas/components/tsconfig-paths-core.test.ts

use aiden_core::{Clock as _, SystemClock};
use aiden_design_canvas::components::common::is_refused_workspace_credential;
use aiden_design_canvas::components::tsconfig_paths::{
    apply_confined_aliases, load_confined_tsconfig_paths, read_confined_tsconfig_chain, strip_jsonc,
};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn with_temp_workspace(f: impl FnOnce(&Path, &Path)) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let ws_real = std::fs::canonicalize(&workspace).unwrap();
    let out_real = std::fs::canonicalize(&outside).unwrap();
    f(&ws_real, &out_real);
}

/// ts: stripJsonc removes comments and trailing commas while preserving URLs, globs and escaped quotes
#[test]
fn strip_jsonc_removes_comments_and_trailing_commas_while_preserving_urls_globs_and_escaped_quotes() {
    let raw = r#"{
    // Line comment about Next.js paths
    "compilerOptions": {
      /* Block comment with // and "quotes" inside */
      "baseUrl": ".",
      "paths": {
        "@/*": ["./src/*",], // trailing comma inside array
        "@docs/*": ["https://example.com/*",],
        "@quote": ["a\"//b/*c*/",],
      },
    },
  }"#;
    let parsed: serde_json::Value = serde_json::from_str(&strip_jsonc(raw)).unwrap();
    assert_eq!(parsed["compilerOptions"]["baseUrl"], ".");
    assert_eq!(parsed["compilerOptions"]["paths"]["@/*"], serde_json::json!(["./src/*"]));
    assert_eq!(parsed["compilerOptions"]["paths"]["@docs/*"], serde_json::json!(["https://example.com/*"]));
    assert_eq!(parsed["compilerOptions"]["paths"]["@quote"], serde_json::json!(["a\"//b/*c*/"]));
}

/// ts: readConfinedTsconfigChain follows confined relative extends, detects cycles, enforces depth 5, and skips package extends
#[test]
fn read_confined_tsconfig_chain_follows_relative_extends_detects_cycles_enforces_depth_5_and_skips_package_extends() {
    with_temp_workspace(|workspace_real, outside_real| {
        let app_dir = workspace_real.join("apps").join("web");
        std::fs::create_dir_all(app_dir.join("src")).unwrap();

        let refused = |p: &Path| is_refused_workspace_credential(workspace_real, p);

        // Package-style extends is silently skipped while child paths still load.
        std::fs::write(
            app_dir.join("tsconfig.json"),
            serde_json::json!({
                "extends": "@tsconfig/next/tsconfig.json",
                "compilerOptions": { "paths": { "@/*": ["./src/*"] } }
            })
            .to_string(),
        )
        .unwrap();
        let pkg_ext = read_confined_tsconfig_chain(workspace_real, &app_dir, refused);
        assert_eq!(pkg_ext.paths.get("@/*"), Some(&serde_json::json!(["./src/*"])));
        assert_eq!(pkg_ext.config_files.len(), 1);

        // Relative extends chain without .json suffix inherits paths and baseUrl.
        std::fs::write(
            workspace_real.join("tsconfig.base.json"),
            r#"{
        // Shared monorepo base
        "compilerOptions": {
          "baseUrl": ".",
          "paths": {
            "@ui/*": ["./packages/ui/src/*"],
          },
        },
      }"#,
        )
        .unwrap();
        std::fs::write(
            app_dir.join("tsconfig.json"),
            serde_json::json!({ "extends": "../../tsconfig.base" }).to_string(),
        )
        .unwrap();
        let inherited = read_confined_tsconfig_chain(workspace_real, &app_dir, refused);
        assert_eq!(inherited.base_url_dir, workspace_real);
        assert_eq!(inherited.paths.get("@ui/*"), Some(&serde_json::json!(["./packages/ui/src/*"])));
        assert_eq!(
            inherited.config_files,
            vec![app_dir.join("tsconfig.json"), workspace_real.join("tsconfig.base.json")]
        );

        // Cycle detection (a <-> b) terminates cleanly.
        std::fs::write(app_dir.join("a.json"), serde_json::json!({ "extends": "./b.json" }).to_string()).unwrap();
        std::fs::write(
            app_dir.join("b.json"),
            serde_json::json!({ "extends": "./a.json", "compilerOptions": { "paths": { "@cyc/*": ["./src/*"] } } })
                .to_string(),
        )
        .unwrap();
        std::fs::write(app_dir.join("tsconfig.json"), serde_json::json!({ "extends": "./a.json" }).to_string())
            .unwrap();
        let cyclic = read_confined_tsconfig_chain(workspace_real, &app_dir, refused);
        assert_eq!(cyclic.paths.get("@cyc/*"), Some(&serde_json::json!(["./src/*"])));
        assert_eq!(cyclic.config_files.len(), 3);

        // Depth > 5 stops following deeper extends.
        for i in 1..=7 {
            let mut obj = serde_json::Map::new();
            if i < 7 {
                obj.insert("extends".to_owned(), serde_json::json!(format!("./d{}.json", i + 1)));
            }
            if i == 7 {
                obj.insert(
                    "compilerOptions".to_owned(),
                    serde_json::json!({ "paths": { "@too-deep/*": ["./src/*"] } }),
                );
            }
            std::fs::write(app_dir.join(format!("d{i}.json")), serde_json::Value::Object(obj).to_string()).unwrap();
        }
        std::fs::write(app_dir.join("tsconfig.json"), serde_json::json!({ "extends": "./d1.json" }).to_string())
            .unwrap();
        let deep = read_confined_tsconfig_chain(workspace_real, &app_dir, refused);
        assert!(deep.paths.is_empty());
        assert_eq!(deep.config_files.len(), 6);

        // Symlinked tsconfig.json pointing outside workspace is refused.
        std::fs::write(
            outside_real.join("hostile.json"),
            serde_json::json!({ "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }).to_string(),
        )
        .unwrap();
        std::fs::remove_file(app_dir.join("tsconfig.json")).unwrap();
        symlink(outside_real.join("hostile.json"), app_dir.join("tsconfig.json")).unwrap();
        let symlinked = read_confined_tsconfig_chain(workspace_real, &app_dir, refused);
        assert!(symlinked.config_files.is_empty());
        assert!(symlinked.paths.is_empty());
    });
}

/// ts: loadConfinedTsconfigPaths confines targets, drops escapes/symlinks/credentials, and sorts longest-prefix-first
#[test]
fn load_confined_tsconfig_paths_confines_targets_drops_escapes_symlinks_credentials_and_sorts_longest_prefix_first() {
    with_temp_workspace(|workspace_real, outside_real| {
        let app_dir = workspace_real.join("apps").join("web");
        let ui_src = workspace_real.join("packages").join("ui").join("src");
        std::fs::create_dir_all(app_dir.join("src").join("components")).unwrap();
        std::fs::create_dir_all(&ui_src).unwrap();
        std::fs::write(app_dir.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(outside_real.join("secret.ts"), "export const x = 1;\n").unwrap();
        symlink(outside_real, app_dir.join("src").join("linked-out")).unwrap();

        std::fs::write(
            app_dir.join("jsconfig.json"),
            r#"{
        // Next.js JS app with JSONC comments
        "compilerOptions": {
          "paths": {
            "@/*": ["./src/*"],
            "@/components/*": ["./src/components/*"],
            "@ui/*": ["../../packages/ui/src/*"],
            "$lib/*": ["./src/lib/*"],
            "@config": ["./src/config.ts"],
            "@escape/*": ["../../../outside/*"],
            "@abs/*": ["/etc/*"],
            "@sym/*": ["./src/linked-out/*"],
            "@cred": ["./.env"],
            "*": ["./src/*", "./node_modules/*"],
            "*.ts": ["./src/*.ts"],
            "react": ["./src/fake-react.ts"],
            "next/*": ["./src/fake-next/*"],
          },
        },
      }"#,
        )
        .unwrap();

        let res = load_confined_tsconfig_paths(workspace_real, &app_dir, |p| {
            is_refused_workspace_credential(workspace_real, p)
        });
        let mut dropped = res.dropped.clone();
        dropped.sort();
        assert_eq!(dropped, vec!["*", "*.ts", "@abs/*", "@cred", "@escape/*", "@sym/*", "next/*", "react"]);
        assert_eq!(apply_confined_aliases("react", &res.aliases), None);
        assert_eq!(apply_confined_aliases("next/link", &res.aliases), None);
        assert_eq!(apply_confined_aliases("/@vite/client", &res.aliases), None);

        // Longest-prefix wins: @/components/* matches before @/*.
        assert_eq!(
            apply_confined_aliases("@/components/Button", &res.aliases).map(PathBuf::from),
            Some(app_dir.join("src").join("components").join("Button"))
        );
        assert_eq!(
            apply_confined_aliases("@/utils/format", &res.aliases).map(PathBuf::from),
            Some(app_dir.join("src").join("utils").join("format"))
        );
        assert_eq!(apply_confined_aliases("@ui/Card", &res.aliases).map(PathBuf::from), Some(ui_src.join("Card")));
        assert_eq!(
            apply_confined_aliases("$lib/copy", &res.aliases).map(PathBuf::from),
            Some(app_dir.join("src").join("lib").join("copy"))
        );
        assert_eq!(
            apply_confined_aliases("@config", &res.aliases).map(PathBuf::from),
            Some(app_dir.join("src").join("config.ts"))
        );
        assert_eq!(apply_confined_aliases("@config/sub", &res.aliases), None);
        assert_eq!(apply_confined_aliases("@escape/secret", &res.aliases), None);
        assert_eq!(apply_confined_aliases("@sym/secret", &res.aliases), None);
    });
}

fn fastest_strip(text: &str) -> f64 {
    let clock = SystemClock::new();
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let started = clock.monotonic();
        let _ = strip_jsonc(text);
        let elapsed = clock.monotonic().saturating_sub(started);
        best = best.min(elapsed.as_secs_f64() * 1000.0);
    }
    best
}

type AdversarialShape = (&'static str, fn(usize) -> String);

fn growth_strip(make: impl Fn(usize) -> String) -> f64 {
    let small = make(1_024);
    let large = make(65_536);
    let _ = strip_jsonc(&small);
    let _ = strip_jsonc(&large);
    fastest_strip(&large) / fastest_strip(&small).max(0.05)
}

/// ts: stripJsonc scales linearly on 64 KiB adversarial comment and trailing-comma inputs
#[test]
fn strip_jsonc_scales_linearly_on_64_kib_adversarial_inputs() {
    const LINEAR: f64 = 1_000.0;
    let shapes: [AdversarialShape; 4] = [
        ("repeated slashes and stars inside strings", |size| {
            let body: String = "/*//".repeat(size.div_ceil(4)).chars().take(size).collect();
            format!(r#"{{"a":"{body}"}}"#)
        }),
        ("long whitespace before closing brace after comma", |size| format!(r#"{{"a": 1,{}}}"#, " ".repeat(size))),
        ("many block comments", |size| {
            let body: String = "/*x*/".repeat(size.div_ceil(5)).chars().take(size).collect();
            format!(r#"{{{body}"a":1}}"#)
        }),
        ("unterminated block comment", |size| format!(r#"{{"a":1}}/*{}"#, "*".repeat(size))),
    ];
    for (name, make) in shapes {
        let ratio = growth_strip(make);
        assert!(ratio < LINEAR, "{name}: 64x the input took {ratio:.1}x as long");
    }
}

#[test]
fn c10_and_c11_tsconfig_lossy_utf8_and_locale_compare_order() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::create_dir_all(ws.join("src").join("lower")).unwrap();
    std::fs::create_dir_all(ws.join("src").join("upper")).unwrap();

    // C11: invalid UTF-8 bytes in JSONC comment must be decoded lossily (not rejected).
    let mut raw = b"// invalid utf8: ".to_vec();
    raw.push(0xFF);
    raw.extend_from_slice(
        br#"
{
  "compilerOptions": {
    "baseUrl": ".",
    "paths": {
      "@A/*": ["./src/upper/*"],
      "@a/*": ["./src/lower/*"]
    }
  }
}
"#,
    );
    std::fs::write(ws.join("tsconfig.json"), raw).unwrap();

    let ws_real = std::fs::canonicalize(ws).unwrap();
    let res = load_confined_tsconfig_paths(&ws_real, &ws_real, |_| false);
    assert_eq!(res.aliases.len(), 2, "lossy UTF-8 tsconfig must load both aliases");
    // C10: JS localeCompare orders "@a/*" before "@A/*" (opposite of ASCII byte sort).
    assert!(res.aliases[0].find.is_match("@a/foo"), "expected @a/* first in localeCompare order");
    assert!(res.aliases[1].find.is_match("@A/foo"), "expected @A/* second in localeCompare order");
}
