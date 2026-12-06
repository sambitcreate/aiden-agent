//! port-of: scripts/model-catalog-check-core.test.ts

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]
//!
//! The advisory release check that compares Aiden's bundled model ids with the live list.

use aiden_xtask::model_catalog_check::{LiveCatalog, check_provider_catalog, format_catalog_report};

fn models(ids: &[&str]) -> LiveCatalog {
    LiveCatalog::Models(ids.iter().map(|id| (*id).to_owned()).collect())
}

fn bundled(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// ts: a model live on pi.dev but not bundled is missing; a bundled one pi.dev dropped is retired
#[test]
fn a_model_live_on_pi_dev_but_not_bundled_is_missing_a_bundled_one_pi_dev_dropped_is_retired() {
    let check = check_provider_catalog(
        "google",
        &bundled(&["gemini-4-argon", "gemini-3-old"]),
        &models(&["gemini-4-argon", "gemini-4-neon", "gemini-4-carbon"]),
    );
    assert_eq!(check.missing, vec!["gemini-4-carbon".to_owned(), "gemini-4-neon".to_owned()]);
    assert_eq!(check.retired, vec!["gemini-3-old".to_owned()]);
}

/// ts: the report warns once per provider that is behind and names the missing models
#[test]
fn the_report_warns_once_per_provider_that_is_behind_and_names_the_missing_models() {
    let report = format_catalog_report(
        &[
            check_provider_catalog(
                "google",
                &bundled(&["gemini-4-argon"]),
                &models(&["gemini-4-argon", "gemini-4-neon"]),
            ),
            check_provider_catalog("openai", &bundled(&["gpt-6"]), &models(&["gpt-6"])),
            check_provider_catalog("future", &[], &LiveCatalog::NeedsPi("1.7.0".to_owned())),
            check_provider_catalog("offline", &bundled(&["x"]), &LiveCatalog::Error("HTTP 503".to_owned())),
            check_provider_catalog("unlisted", &bundled(&["y"]), &LiveCatalog::None),
        ],
        "1.6.0",
    );
    assert!(report.outdated);
    assert_eq!(report.warnings.len(), 2);
    assert!(report.warnings[0].starts_with("google: 1 model missing "));
    assert!(report.warnings[0].ends_with("gemini-4-neon"));
    assert!(report.warnings[1].starts_with("future: "));
    assert!(report.warnings[1].contains("needs Pi 1.7.0"));
    assert!(report.markdown.contains("| google | `gemini-4-neon` |"));
    assert!(report.markdown.contains("Couldn't check: offline (HTTP 503)"));
    // A provider with no live list, or one that failed, is never reported as retired.
    assert!(!report.markdown.contains("unlisted:"));
    assert!(!report.markdown.contains("offline:"));
}

/// ts: with nothing missing the report says the lists are current and raises no warning
#[test]
fn with_nothing_missing_the_report_says_the_lists_are_current_and_raises_no_warning() {
    let report =
        format_catalog_report(&[check_provider_catalog("google", &bundled(&["a", "b"]), &models(&["a"]))], "1.6.0");
    assert!(!report.outdated);
    assert!(report.warnings.is_empty());
    assert!(report.markdown.contains("include every model pi.dev lists"));
    assert!(report.markdown.contains("1 built-in model is gone from pi.dev"));
}
