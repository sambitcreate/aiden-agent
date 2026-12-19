//! port-of: main/services/design-canvas/design-md/component-refs.test.ts

use std::os::unix::fs::symlink;

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::design_md::component_refs::{
    ComponentRefWatchTarget, DESIGN_MD_COMPONENT_REF_LIMIT, DESIGN_MD_COMPONENT_REF_MAX_BYTES, DesignMdComponentRef,
    DesignMdComponentRefStatus, extract_design_md_component_refs, resolve_component_ref_watch_targets,
    resolve_design_md_component_ref_status,
};
use tempfile::tempdir;

/// ts: extractDesignMdComponentRefs parses YAML (2-space & 4-space) and prose ## Components, skipping code fences and emails
#[test]
fn extract_design_md_component_refs_parses_yaml_and_prose_skipping_fences_and_emails() {
    let md = r#"---
title: Demo
components:
    button-primary:
        canvas: "@src/components/Button.canvas.tsx#Primary"
    card-shell:
        file: "@src/components/Card.canvas.jsx"
other:
    ignored: "@src/components/Ignored.canvas.tsx"
---

## Overview

Contact design@src/components/Email.canvas.tsx or see @src/components/OutsideSection.canvas.tsx.

## Components

### button-secondary
See `@src/components/Button.canvas.tsx#Secondary`.

### badge-item
Inline ref (@src/components/Badge.canvas.tsx).

```tsx
// Fenced example must be skipped:
// @src/components/Fenced.canvas.tsx
```

## Tokens

@src/components/AfterComponents.canvas.tsx
"#;

    let refs = extract_design_md_component_refs(md, "DESIGN.md", ".");
    let summary: Vec<(&str, Option<&str>, Option<&str>)> =
        refs.iter().map(|r| (r.file.as_str(), r.export_name.as_deref(), r.component_name.as_deref())).collect();
    assert_eq!(
        summary,
        vec![
            ("src/components/Button.canvas.tsx", Some("Primary"), Some("button-primary")),
            ("src/components/Card.canvas.jsx", None, Some("card-shell")),
            ("src/components/Button.canvas.tsx", Some("Secondary"), Some("button-secondary")),
            ("src/components/Badge.canvas.tsx", None, Some("badge-item")),
        ]
    );
}

/// ts: extractDesignMdComponentRefs & resolveDesignMdComponentRefStatus handle docs/DESIGN.md relative .., m-r2-4 two-candidate fallback, and monorepo apps/web confinement
#[tokio::test]
async fn extract_and_resolve_handle_docs_relative_fallback_and_monorepo_confinement() {
    let ws = tempdir().expect("ws tempdir");
    std::fs::create_dir_all(ws.path().join("docs")).expect("mkdir docs");
    std::fs::create_dir_all(ws.path().join("src/components")).expect("mkdir src/components");
    std::fs::write(ws.path().join("src/components/Button.canvas.tsx"), "export function Primary() { return null; }\n")
        .expect("write button");

    let docs_md = "## Components\n\n- @../src/components/Button.canvas.tsx#Primary\n- @src/components/Button.canvas.tsx#Secondary\n- @../../outside.canvas.tsx\n";
    let docs_parsed = extract_design_md_component_refs(docs_md, "docs/DESIGN.md", ".");
    assert_eq!(docs_parsed.len(), 2, "escape @../../outside.canvas.tsx rejected");
    assert_eq!(docs_parsed[0].candidates, vec!["src/components/Button.canvas.tsx"]);
    assert_eq!(
        docs_parsed[1].candidates,
        vec!["docs/src/components/Button.canvas.tsx", "src/components/Button.canvas.tsx"]
    );

    let docs_resolved = resolve_design_md_component_ref_status(ws.path(), ".", &docs_parsed).await;
    assert_eq!(
        docs_resolved,
        vec![
            DesignMdComponentRef {
                file: "src/components/Button.canvas.tsx".to_owned(),
                export_name: Some("Primary".to_owned()),
                component_name: None,
                status: DesignMdComponentRefStatus::Ok,
            },
            DesignMdComponentRef {
                file: "src/components/Button.canvas.tsx".to_owned(),
                export_name: Some("Secondary".to_owned()),
                component_name: None,
                status: DesignMdComponentRefStatus::Ok,
            },
        ]
    );

    let dup_md = "## Components\n\n- @../src/components/Button.canvas.tsx\n- @src/components/Button.canvas.tsx\n";
    let dup_resolved = resolve_design_md_component_ref_status(
        ws.path(),
        ".",
        &extract_design_md_component_refs(dup_md, "docs/DESIGN.md", "."),
    )
    .await;
    assert_eq!(
        dup_resolved,
        vec![DesignMdComponentRef {
            file: "src/components/Button.canvas.tsx".to_owned(),
            export_name: None,
            component_name: None,
            status: DesignMdComponentRefStatus::Ok,
        }]
    );

    std::fs::create_dir_all(ws.path().join("apps/web/src")).expect("mkdir apps/web/src");
    std::fs::write(ws.path().join("apps/web/src/Hero.canvas.tsx"), "export function Hero() { return null; }\n")
        .expect("write hero");
    let mono_md = "## Components\n\n- @apps/web/src/Hero.canvas.tsx#Hero\n- @src/Hero.canvas.tsx#Alt\n- @apps/other/src/Other.canvas.tsx\n";
    let mono_parsed = extract_design_md_component_refs(mono_md, "DESIGN.md", "apps/web");
    assert_eq!(mono_parsed.len(), 2, "@apps/other/... must be rejected for appRoot apps/web");
    let mono_resolved = resolve_design_md_component_ref_status(ws.path(), "apps/web", &mono_parsed).await;
    assert_eq!(
        mono_resolved,
        vec![
            DesignMdComponentRef {
                file: "src/Hero.canvas.tsx".to_owned(),
                export_name: Some("Hero".to_owned()),
                component_name: None,
                status: DesignMdComponentRefStatus::Ok,
            },
            DesignMdComponentRef {
                file: "src/Hero.canvas.tsx".to_owned(),
                export_name: Some("Alt".to_owned()),
                component_name: None,
                status: DesignMdComponentRefStatus::Ok,
            },
        ]
    );
}

/// ts: resolveDesignMdComponentRefStatus reports 3-state ok/missing/unreadable, enforces 256 KiB cap, symlink refusal, credential refusal, and 40-ref cap
#[tokio::test]
async fn resolve_reports_3_state_enforces_256_kib_cap_symlink_credential_refusal_and_40_ref_cap() {
    let ws = tempdir().expect("ws");
    let outside = tempdir().expect("outside");

    std::fs::create_dir_all(ws.path().join("src")).expect("mkdir src");
    std::fs::write(ws.path().join("src/Ok.canvas.tsx"), "export function Ok() { return null; }\n").expect("write ok");
    std::fs::write(ws.path().join("src/Huge.canvas.tsx"), "x".repeat(DESIGN_MD_COMPONENT_REF_MAX_BYTES as usize + 16))
        .expect("write huge");
    std::fs::write(outside.path().join("LinkTarget.canvas.tsx"), "export function L() { return null; }\n")
        .expect("write outside");
    symlink(outside.path().join("LinkTarget.canvas.tsx"), ws.path().join("src/Linked.canvas.tsx")).expect("symlink");

    let md = [
        "## Components",
        "",
        "- @src/Ok.canvas.tsx",
        "- @src/Missing.canvas.tsx",
        "- @src/Linked.canvas.tsx",
        "- @src/Huge.canvas.tsx",
        "- @.env.canvas.tsx",
        "- @.aws/Cred.canvas.tsx",
        "- @src/api_secret.json",
    ]
    .join("\n");

    let parsed = extract_design_md_component_refs(&md, "DESIGN.md", ".");
    assert!(!parsed.iter().any(|r| r.raw_path.contains(".env")), "hidden dotfile rejected");
    assert!(!parsed.iter().any(|r| r.raw_path.contains(".aws")), "protected credential dir rejected");
    assert!(!parsed.iter().any(|r| r.raw_path.contains("api_secret")), "non-canvas credential file rejected");

    let resolved = resolve_design_md_component_ref_status(ws.path(), ".", &parsed).await;
    assert_eq!(
        resolved,
        vec![
            DesignMdComponentRef {
                file: "src/Ok.canvas.tsx".to_owned(),
                export_name: None,
                component_name: None,
                status: DesignMdComponentRefStatus::Ok,
            },
            DesignMdComponentRef {
                file: "src/Missing.canvas.tsx".to_owned(),
                export_name: None,
                component_name: None,
                status: DesignMdComponentRefStatus::Missing,
            },
            DesignMdComponentRef {
                file: "src/Linked.canvas.tsx".to_owned(),
                export_name: None,
                component_name: None,
                status: DesignMdComponentRefStatus::Unreadable,
            },
            DesignMdComponentRef {
                file: "src/Huge.canvas.tsx".to_owned(),
                export_name: None,
                component_name: None,
                status: DesignMdComponentRefStatus::Unreadable,
            },
        ]
    );

    let mut many_lines = vec!["## Components".to_owned(), String::new()];
    for i in 0..60 {
        many_lines.push(format!("- @src/Comp{i}.canvas.tsx"));
    }
    let many_resolved = resolve_design_md_component_ref_status(
        ws.path(),
        ".",
        &extract_design_md_component_refs(&many_lines.join("\n"), "DESIGN.md", "."),
    )
    .await;
    assert_eq!(many_resolved.len(), DESIGN_MD_COMPONENT_REF_LIMIT);

    let targets = resolve_component_ref_watch_targets(
        ws.path(),
        ".",
        &["src/Ok.canvas.tsx", "src/future/nested/Card.canvas.tsx"],
    )
    .await;
    assert_eq!(
        targets,
        vec![
            ComponentRefWatchTarget { folder: "src".to_owned(), name: "Ok.canvas.tsx".to_owned() },
            ComponentRefWatchTarget { folder: "src".to_owned(), name: "future".to_owned() },
        ]
    );
}

fn fastest_extract_ms(clock: &SystemClock, text: &str) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let start = clock.monotonic();
        let _ = extract_design_md_component_refs(text, "DESIGN.md", ".");
        let elapsed_ms = (clock.monotonic() - start).as_secs_f64() * 1_000.0;
        if elapsed_ms < best {
            best = elapsed_ms;
        }
    }
    best
}

fn growth_extract(clock: &SystemClock, make: impl Fn(usize) -> String) -> f64 {
    let small = make(1_024);
    let large = make(65_536);
    let _ = extract_design_md_component_refs(&small, "DESIGN.md", ".");
    let _ = extract_design_md_component_refs(&large, "DESIGN.md", ".");
    fastest_extract_ms(clock, &large) / fastest_extract_ms(clock, &small).max(0.05)
}

/// ts: extractDesignMdComponentRefs scales linearly on 64 KiB adversarial lines (m11)
#[test]
fn extract_design_md_component_refs_scales_linearly_on_64_kib_adversarial_lines() {
    const LINEAR: f64 = 1_000.0;
    let clock = SystemClock::new();
    type ShapeBuilder = fn(usize) -> String;
    let shapes: [(&str, ShapeBuilder); 4] = [
        ("repeated @ signs", |size| format!("## Components\n\n{}\n", "@".repeat(size))),
        ("long heading spaces", |size| format!("##{}Components\n\n@src/A.canvas.tsx\n", " ".repeat(size))),
        ("long yaml line", |size| {
            let body: String = "a@b".repeat(size.div_ceil(3)).chars().take(size).collect();
            format!("---\ncomponents:\n  btn: \"{body}\"\n---\n")
        }),
        ("unclosed fence", |size| {
            let body: String = "@src/A.canvas.tsx ".repeat(size.div_ceil(18)).chars().take(size).collect();
            format!("## Components\n\n```\n{body}\n")
        }),
    ];
    for (name, make) in shapes {
        let ratio = growth_extract(&clock, make);
        assert!(ratio < LINEAR, "{name}: 64x input took {ratio:.1}x");
    }
}
