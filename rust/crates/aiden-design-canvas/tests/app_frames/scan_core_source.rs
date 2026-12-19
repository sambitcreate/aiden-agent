//! port-of: main/services/design-canvas/app-frames/scan-core-source.test.ts

use aiden_design_canvas::app_frames::scan_core_source::{SCAN_CORE_SOURCE, SCAN_MAX_ELEMENTS, SCAN_MAX_EXAMPLES};
use aiden_design_canvas::app_frames::support::{
    DESIGN_BRIDGE_CORE_SOURCE, INSPECT_CORE_PAGE_HELPERS, validate_js_expression,
};
use serde_json::Value;

use crate::js_dom::JsPage;

const ORIGIN: &str = "http://127.0.0.1:5173";

fn run_scan(page: &JsPage) -> Value {
    let code = format!(
        r##"(() => {{
  const doc = window.document;
  const host = window.parent;
  const PREFIX = "aiden-app:";
  const send = () => {{}};
{DESIGN_BRIDGE_CORE_SOURCE}
  const scanner = ({SCAN_CORE_SOURCE})(window, {INSPECT_CORE_PAGE_HELPERS});
  return scanner.scan();
}})()"##
    );
    page.eval_json(&code)
}

fn find_group<'a>(out: &'a Value, property: &str, value: &str) -> Option<&'a Value> {
    out["groups"]
        .as_array()?
        .iter()
        .find(|g| g["property"].as_str() == Some(property) && g["value"].as_str() == Some(value))
}

/// ts: scan groups visible elements by property and value with at most 3 examples each
#[test]
fn scan_groups_visible_elements_max_3_examples() {
    assert!(validate_js_expression(SCAN_CORE_SOURCE).is_ok());
    let html = r#"<!doctype html><html><body>
      <div id="a" style="padding:16px;border-radius:8px;background-color:rgb(240, 246, 252)">A</div>
      <div id="b" style="padding:16px;border-radius:8px;background-color:rgb(240, 246, 252)">B</div>
      <div id="c" style="padding:16px;border-radius:8px;background-color:rgb(240, 246, 252)">C</div>
      <div id="d" style="padding:16px;border-radius:8px;background-color:rgb(240, 246, 252)">D</div>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.set_all_visible();

    let out = run_scan(&page);
    assert_eq!(out["truncated"].as_bool(), Some(false));
    let pad = find_group(&out, "padding", "16px").expect("padding group");
    assert_eq!(pad["count"].as_u64(), Some(4));
    let examples = pad["examples"].as_array().expect("examples");
    assert_eq!(examples.len(), SCAN_MAX_EXAMPLES);
    assert_eq!(examples[0]["selector"].as_str(), Some("#a"));
    assert_eq!(examples[1]["selector"].as_str(), Some("#b"));
    assert_eq!(examples[2]["selector"].as_str(), Some("#c"));
}

/// ts: scan skips display none, visibility hidden, zero-size, off-viewport and the bridge's own elements
#[test]
fn scan_skips_hidden_zero_offviewport_and_bridge() {
    let html = r#"<!doctype html><html><body>
      <div id="hidden-tree" style="display:none;padding:11px"><span id="child-in-none" style="padding:12px">No</span></div>
      <div id="vis-hidden" style="visibility:hidden;padding:13px"><span id="vis-child" style="visibility:visible;padding:14px">Yes</span></div>
      <div id="zero" style="padding:15px">Zero</div>
      <div id="offscreen" style="padding:17px">Off</div>
      <div id="bridge" data-aiden-bridge="hover" style="padding:19px">Bridge</div>
      <div id="shown" style="padding:21px">Shown</div>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.eval_void("window.innerWidth = 800; window.innerHeight = 600;");
    page.set_all_visible();
    page.set_box("#zero", 0.0, 0.0, 0.0, 20.0);
    page.set_box("#offscreen", 900.0, 0.0, 100.0, 20.0);

    let out = run_scan(&page);
    assert!(find_group(&out, "padding", "11px").is_none());
    assert!(find_group(&out, "padding", "12px").is_none(), "display:none skips subtree");
    assert!(find_group(&out, "padding", "13px").is_none());
    assert!(find_group(&out, "padding", "14px").is_some(), "visibility:hidden visits visible child");
    assert!(find_group(&out, "padding", "15px").is_none());
    assert!(find_group(&out, "padding", "17px").is_none());
    assert!(find_group(&out, "padding", "19px").is_none());
    assert_eq!(find_group(&out, "padding", "21px").and_then(|g| g["count"].as_u64()), Some(1));
}

/// ts: a tag named like an Object.prototype member (constructor, toString) isn't skipped, nor is its subtree
#[test]
fn object_prototype_named_tags_are_not_skipped() {
    let html = r#"<!doctype html><html><body>
      <constructor style="padding:14px"><tostring style="padding:18px">Hi</tostring></constructor>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.set_all_visible();

    let out = run_scan(&page);
    assert_eq!(find_group(&out, "padding", "14px").and_then(|g| g["count"].as_u64()), Some(1));
    assert_eq!(find_group(&out, "padding", "18px").and_then(|g| g["count"].as_u64()), Some(1));
}

/// ts: scan reads gaps only for flex and grid, and colour and type only for elements with their own text
#[test]
fn scan_gaps_only_flex_grid_and_text_only_own_text() {
    let html = r#"<!doctype html><html><body>
      <div id="blk" style="display:block;row-gap:12px;font-size:20px;color:rgb(10, 20, 30)">
        <span id="txt" style="font-size:24px;line-height:30px;color:rgb(40, 50, 60)">Hello</span>
      </div>
      <div id="flx" style="display:inline-flex;row-gap:16px;column-gap:20px"></div>
      <div id="grd" style="display:grid;row-gap:24px"></div>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.set_all_visible();

    let out = run_scan(&page);
    assert!(find_group(&out, "gap", "12px").is_none(), "block gap ignored");
    assert_eq!(find_group(&out, "gap", "16px").and_then(|g| g["count"].as_u64()), Some(1));
    assert_eq!(find_group(&out, "gap", "20px").and_then(|g| g["count"].as_u64()), Some(1));
    assert_eq!(find_group(&out, "gap", "24px").and_then(|g| g["count"].as_u64()), Some(1));

    // Only #txt has own text, not #blk
    assert!(find_group(&out, "fontSize", "20px").is_none());
    assert!(find_group(&out, "color", "rgb(10, 20, 30)").is_none());
    assert_eq!(find_group(&out, "fontSize", "24px").and_then(|g| g["count"].as_u64()), Some(1));
    assert_eq!(find_group(&out, "lineHeight", "30px").and_then(|g| g["count"].as_u64()), Some(1));
    assert_eq!(find_group(&out, "color", "rgb(40, 50, 60)").and_then(|g| g["count"].as_u64()), Some(1));
}

/// ts: padding: 13px is one 13px padding use; padding: 13px 16px is one of each
#[test]
fn padding_family_deduplicates_per_element() {
    let html = r#"<!doctype html><html><body>
      <div id="one" style="padding:13px"></div>
      <div id="two" style="padding:13px 16px"></div>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.set_all_visible();

    let out = run_scan(&page);
    assert_eq!(find_group(&out, "padding", "13px").and_then(|g| g["count"].as_u64()), Some(2));
    assert_eq!(find_group(&out, "padding", "16px").and_then(|g| g["count"].as_u64()), Some(1));
}

/// ts: 0px padding, 0px radius, a 9999px radius, normal line height, a normal gap and transparent backgrounds send no group
#[test]
fn always_on_values_send_no_group() {
    let html = r#"<!doctype html><html><body>
      <div style="display:flex;padding:0px;border-radius:0px;row-gap:normal;line-height:normal;background-color:transparent"></div>
      <div style="border-radius:9999px;background-color:rgba(0, 0, 0, 0)"></div>
      <div style="background-color:oklch(0.5 0.1 200 / 0)"></div>
      <div style="background-color:rgb(255, 0, 0)"></div>
    </body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    page.set_all_visible();

    let out = run_scan(&page);
    assert!(find_group(&out, "padding", "0px").is_none());
    assert!(find_group(&out, "radius", "0px").is_none());
    assert!(find_group(&out, "radius", "9999px").is_none());
    assert!(find_group(&out, "lineHeight", "normal").is_none());
    assert!(find_group(&out, "gap", "normal").is_none());
    assert!(find_group(&out, "backgroundColor", "transparent").is_none());
    assert!(find_group(&out, "backgroundColor", "rgba(0, 0, 0, 0)").is_none());
    assert!(find_group(&out, "backgroundColor", "oklch(0.5 0.1 200 / 0)").is_none());
    // Opaque red IS kept!
    assert_eq!(find_group(&out, "backgroundColor", "rgb(255, 0, 0)").and_then(|g| g["count"].as_u64()), Some(1));
}

/// ts: scan stops at 1500 elements and says truncated
#[test]
fn scan_stops_at_1500_elements() {
    let mut body = String::new();
    for _ in 0..1600 {
        body.push_str(r#"<div style="padding:8px"></div>"#);
    }
    let html = format!("<!doctype html><html><body>{body}</body></html>");
    let page = JsPage::new(&html, ORIGIN);
    page.eval_void("window.innerHeight = 10000;");
    page.set_all_visible();

    let out = run_scan(&page);
    assert_eq!(out["truncated"].as_bool(), Some(true));
    assert_eq!(out["elements"].as_u64(), Some(SCAN_MAX_ELEMENTS as u64));
}

/// ts: scan stops at the time budget
#[test]
fn scan_stops_at_time_budget() {
    let mut body = String::new();
    for _ in 0..200 {
        body.push_str(r#"<div style="padding:8px"></div>"#);
    }
    let html = format!("<!doctype html><html><body>{body}</body></html>");
    let page = JsPage::new(&html, ORIGIN);
    page.set_all_visible();
    page.eval_void(
        r#"
        let calls = 0;
        globalThis.__setPerfNow(() => {
          calls += 1;
          return calls === 1 ? 0 : 100;
        });
        "#,
    );

    let out = run_scan(&page);
    assert_eq!(out["truncated"].as_bool(), Some(true));
    assert_eq!(out["elements"].as_u64(), Some(50));
}
