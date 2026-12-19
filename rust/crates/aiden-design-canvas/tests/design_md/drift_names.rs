//! port-of: main/services/design-canvas/design-md/drift-names.test.ts

use aiden_design_canvas::design_md::lint_client::{
    DesignMdWorkerRequest, DesignMdWorkerResponse, LintOutcome, RunDesignMdWorkerOptions, run_design_md_worker,
};
use aiden_design_canvas::design_md::linter::DesignMdExportFormat;
use aiden_design_core::code_drift::{TypographyPart, css_names_for};

use super::common::fixture;

const FULL: &str = r##"---
name: Drift names
colors:
  primary: "#1A1C1E"
  on-surface: "#FFFFFF"
rounded:
  sm: 4px
  md: 8px
spacing:
  sm: 8px
  md: 16px
typography:
  body:
    fontFamily: Inter
    fontSize: 16px
    fontWeight: 600
    lineHeight: "1.5"
    letterSpacing: 0.02em
  label-lg:
    fontFamily: Inter
    fontSize: 14px
    lineHeight: "20px"
---

## Overview

Tokens of every kind drift checks.
"##;

const DARK: &str = r##"---
name: Dark group
colors:
  primary: "#1A1C1E"
  dark:
    primary: "#F5F5F5"
---

## Overview

A dark group.
"##;

const PARTS: [TypographyPart; 5] = [
    TypographyPart::FontSize,
    TypographyPart::LineHeight,
    TypographyPart::LetterSpacing,
    TypographyPart::FontWeight,
    TypographyPart::FontFamily,
];

async fn token_paths(content: &str) -> Vec<String> {
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: content.to_owned() },
        RunDesignMdWorkerOptions::default(),
    )
    .await
    .expect("lint worker");
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = outcome else {
        panic!("expected ok lint result: {outcome:?}");
    };
    res.symbols.into_iter().map(|(k, _)| k).collect()
}

async fn declared_vars(content: &str, format: DesignMdExportFormat) -> Vec<String> {
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Export { content: content.to_owned(), format },
        RunDesignMdWorkerOptions::default(),
    )
    .await
    .expect("export worker");
    let LintOutcome::Ok(DesignMdWorkerResponse::Export(res)) = outcome else {
        panic!("expected ok export result: {outcome:?}");
    };
    assert!(res.success, "{format:?}: {res:?}");
    let text = res.text.unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            let rest = trimmed.strip_prefix("--")?;
            let colon = rest.find(':')?;
            let name = rest[..colon].trim_end();
            if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { Some(format!("--{name}")) } else { None }
        })
        .collect()
}

fn owners(name: &str, paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for token_path in paths {
        if token_path.starts_with("typography.") {
            for part in PARTS {
                if css_names_for(token_path, Some(part)).iter().any(|n| n == name) {
                    let part_name = match part {
                        TypographyPart::FontSize => "fontSize",
                        TypographyPart::LineHeight => "lineHeight",
                        TypographyPart::LetterSpacing => "letterSpacing",
                        TypographyPart::FontWeight => "fontWeight",
                        TypographyPart::FontFamily => "fontFamily",
                    };
                    out.push(format!("{token_path}.{part_name}"));
                }
            }
        } else if css_names_for(token_path, None).iter().any(|n| n == name) {
            out.push(token_path.clone());
        }
    }
    out
}

/// ts: every name the real exports declare maps back to its token through cssNamesFor: ${label}
#[tokio::test]
async fn every_name_the_real_exports_declare_maps_back_to_its_token_through_css_names_for() {
    let valid = fixture("valid.md");
    let cases: [(&str, &str, &[DesignMdExportFormat]); 3] = [
        ("a fixture of every kind", FULL, &[DesignMdExportFormat::CssVars, DesignMdExportFormat::CssTailwind]),
        ("fixtures/valid.md", &valid, &[DesignMdExportFormat::CssVars, DesignMdExportFormat::CssTailwind]),
        ("a colors.dark group", DARK, &[DesignMdExportFormat::CssVars]),
    ];

    for (label, content, formats) in cases {
        let paths = token_paths(content).await;
        for &format in formats {
            let names = declared_vars(content, format).await;
            assert!(names.len() >= 2, "{label} {format:?} declared {names:?}");
            for name in &names {
                let own = owners(name, &paths);
                assert_eq!(own.len(), 1, "{label} {format:?} {name} -> {own:?}");
            }
        }
    }
}

/// ts: the exports cover every typography part drift compares, and valid.md's weight name
#[tokio::test]
async fn the_exports_cover_every_typography_part_drift_compares_and_valid_mds_weight_name() {
    let valid = fixture("valid.md");
    let tailwind = declared_vars(FULL, DesignMdExportFormat::CssTailwind).await;
    for name in [
        "--text-body",
        "--leading-body",
        "--tracking-body",
        "--font-weight-body",
        "--font-body",
        "--radius-md",
        "--spacing-md",
        "--color-primary",
    ] {
        assert!(tailwind.iter().any(|n| n == name), "{name} in {tailwind:?}");
    }
    assert!(declared_vars(&valid, DesignMdExportFormat::CssTailwind).await.iter().any(|n| n == "--font-weight-body"));
    let vars = declared_vars(DARK, DesignMdExportFormat::CssVars).await;
    let dark_paths = token_paths(DARK).await;
    assert_eq!(owners("--color-dark-primary", &dark_paths), vec!["colors.dark.primary".to_owned()]);
    assert!(vars.iter().any(|n| n == "--color-dark-primary"));
}
