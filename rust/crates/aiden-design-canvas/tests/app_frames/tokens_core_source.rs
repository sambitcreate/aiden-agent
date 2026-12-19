//! port-of: main/services/design-canvas/app-frames/tokens-core-source.test.ts

use aiden_design_canvas::app_frames::sheet_walk_source::APP_SHEET_WALK_SOURCE;
use aiden_design_canvas::app_frames::support::validate_js_expression;
use aiden_design_canvas::app_frames::tokens_core_source::{TOKENS_CORE_SOURCE, TOKENS_MAX_VALUE, TOKENS_MAX_VARS};
use serde_json::{Value, json};

use crate::js_dom::JsPage;

const ORIGIN: &str = "http://127.0.0.1:5173";

fn page_with_css(css: &str, html_attrs: &str) -> JsPage {
    let html = format!("<!doctype html><html {html_attrs}><head><style>{css}</style></head><body></body></html>");
    JsPage::new(&html, ORIGIN)
}

fn run_tokens_core(page: &JsPage) -> Value {
    page.eval_json(&format!("({TOKENS_CORE_SOURCE})(window, {APP_SHEET_WALK_SOURCE}).read()"))
}

/// ts: tokens-read answers the custom properties of :root, :root.dark and :host rules, with computed values and the root font size
#[test]
fn tokens_read_root_dark_host_and_font_size() {
    assert!(validate_js_expression(TOKENS_CORE_SOURCE).is_ok());
    let page = page_with_css(
        r#"
        :root { font-size: 18px; --color-primary: #1b1c1e; --spacing-md: 16px; }
        :root.dark { --color-primary: #f5f5f5; }
        :host { --radius-sm: 4px; }
        "#,
        r#"class="dark""#,
    );
    // `:host` never matches a light-DOM document element, so provide its computed value without listing it.
    page.eval_void(
        r#"
        document._extraRootComputed.set("--radius-sm", "4px");
        document._listExtraRootComputed = false;
        "#,
    );
    let result = run_tokens_core(&page);
    assert_eq!(result["rootFontSize"].as_f64(), Some(18.0));
    assert_eq!(result["truncated"].as_bool(), Some(false));
    assert_eq!(
        result["vars"],
        json!([
            { "name": "--color-primary", "value": "#f5f5f5" },
            { "name": "--spacing-md", "value": "16px" },
            { "name": "--radius-sm", "value": "4px" },
        ])
    );
}

/// ts: a variable defined only in a .card rule isn't collected
#[test]
fn card_rule_variable_not_collected() {
    let page = page_with_css(":root { --accent: #0055ff; } .card { --card-pad: 13px; }", "");
    let result = run_tokens_core(&page);
    assert_eq!(result["rootFontSize"].as_f64(), Some(16.0));
    assert_eq!(result["vars"], json!([{ "name": "--accent", "value": "#0055ff" }]));
}

/// ts: Tailwind v4's @layer theme and an @import's sheet are walked, and the computed listing adds names no rule shows
#[test]
fn tailwind_layer_theme_import_and_computed_listing() {
    let page = page_with_css("", "");
    page.eval_void(
        r##"
        const importedSheet = new CSSStyleSheet([
          new CSSStyleRule(":root", new Map([["--spacing-lg", "24px"]])),
        ]);
        const sheet = new CSSStyleSheet([
          new CSSLayerBlockRule([
            new CSSStyleRule(":root, :host", new Map([["--color-brand", "#123456"]])),
          ]),
          new CSSImportRule("all", importedSheet),
        ]);
        document._extraSheets.push(sheet);
        document._extraRootComputed.set("--runtime-var", "42px");
        "##,
    );
    let result = run_tokens_core(&page);
    assert_eq!(result["truncated"].as_bool(), Some(false));
    assert_eq!(
        result["vars"],
        json!([
            { "name": "--color-brand", "value": "#123456" },
            { "name": "--spacing-lg", "value": "24px" },
            { "name": "--runtime-var", "value": "42px" },
        ])
    );
}

/// ts: tokens-read stops at 400 names and says truncated; bad names and long values are bounded
#[test]
fn tokens_read_caps_400_and_bounds_names_and_values() {
    let page = page_with_css("", "");
    page.eval_void(
        r#"
        const decls = new Map();
        decls.set("--", "bad");
        decls.set("--bad name", "bad");
        decls.set("--" + "a".repeat(99), "too-long-name");
        decls.set("--v0", "x".repeat(300));
        for (let i = 1; i < 410; i++) {
          decls.set("--v" + i, i + "px");
        }
        document._extraSheets.push(new CSSStyleSheet([new CSSStyleRule(":root", decls)]));
        "#,
    );
    let result = run_tokens_core(&page);
    assert_eq!(result["truncated"].as_bool(), Some(true));
    let vars = result["vars"].as_array().expect("vars array");
    assert_eq!(vars.len(), TOKENS_MAX_VARS);
    assert_eq!(vars[0]["name"].as_str(), Some("--v0"));
    assert_eq!(vars[0]["value"].as_str().map(str::len), Some(TOKENS_MAX_VALUE));
}
