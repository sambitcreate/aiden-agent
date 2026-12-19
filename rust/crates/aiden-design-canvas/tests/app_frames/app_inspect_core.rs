//! port-of: main/services/design-canvas/app-frames/app-inspect-core.test.ts

use aiden_design_canvas::app_frames::app_inspect_core::{
    AppInspectArgs, AppInspectLimits, AppInspectPicture, AppInspectPictureError, AppInspectProbeError,
    AppInspectResult, AppInspectTarget, AppInspectTokens, InspectedElementEntry, PixelSize, app_inspect_probe_script,
    app_inspect_token_set, format_design_inspect_answer, inspect_picture_layout, inspect_picture_target_size,
    parse_app_inspect_probe, read_app_inspect_args,
};
use aiden_design_canvas::app_frames::element_source::ResolvedElementSource;
use aiden_design_canvas::app_frames::support::{DESIGN_INSPECT_PAGE_DATA_LINE, validate_js_expression};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::design_tokens::{AppCssVar, DesignMdTokenWire, TokenSource};
use aiden_design_core::inspect_values::{
    DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectSource, DesignInspectValues,
    DesignInspectedElement, InspectPxOrNormal, InspectSteps,
};
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind, DesignRect};
use aiden_json::json;

use crate::js_dom::JsPage;

const ORIGIN: &str = "http://127.0.0.1:5173";
const VP: PixelSize = PixelSize { width: 1280, height: 800 };

fn run_real_probe(page: &JsPage, target: &AppInspectTarget, limit: usize, max_bytes: usize) -> String {
    let script = app_inspect_probe_script(target, limit, max_bytes);
    page.eval_async_json(&script).as_str().expect("probe returns JSON string").to_owned()
}

fn app_frame(id: &str, route: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, "Pricing", "p1");
    f.w = 1280.0;
    f.h = 800.0;
    f.app_root = Some("web".to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.color_scheme = Some(DesignColorScheme::Light);
    f
}

fn sample_element(padding_top: f64) -> DesignInspectedElement {
    DesignInspectedElement {
        selector: "#hero".to_owned(),
        tag: "h1".to_owned(),
        text: "Pricing".to_owned(),
        rect: DesignRect { x: 32.0, y: 32.0, w: 600.0, h: 40.0 },
        parent_rect: Some(DesignRect { x: 0.0, y: 0.0, w: 664.0, h: 600.0 }),
        parent: None,
        values: DesignInspectValues {
            size: DesignInspectSize { width: 600.0, height: 40.0 },
            font: DesignInspectFont {
                family: Some("Inter".to_owned()),
                size: Some(32.0),
                weight: Some(700),
                line_height: Some(InspectPxOrNormal::Px(40.0)),
                tracking: Some(InspectPxOrNormal::Normal),
            },
            box_model: DesignInspectBox {
                padding: [Some(padding_top), Some(0.0), Some(0.0), Some(0.0)],
                display: Some("block".to_owned()),
                gap: DesignInspectGap { row: None, column: None },
                align: None,
                justify: None,
            },
            radius: [Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
            color: Some("#1a1c1e".to_owned()),
            background: None,
            other_space: None,
        },
        crumbs: vec!["body".to_owned(), "h1#hero".to_owned()],
        steps: Some(InspectSteps { parent: true, child: false, previous: false, next: false }),
        source: Some(DesignInspectSource {
            component: Some("Hero".to_owned()),
            owners: vec!["App".to_owned()],
            path: Some("src/Hero.tsx".to_owned()),
            line: Some(10),
            base: None,
        }),
        editable: None,
        own_text: true,
    }
}

/// ts: readAppInspectArgs needs exactly one of selector and point
#[test]
fn read_args_needs_exactly_one_target() {
    assert!(read_app_inspect_args(&json!({}), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "h1", "point": { "x": 1, "y": 1 } }), VP).is_err());
    assert_eq!(
        read_app_inspect_args(&json!({ "selector": "h1" }), VP),
        Ok(AppInspectArgs { target: Some(AppInspectTarget::Selector("h1".to_owned())), limit: 1, picture: false })
    );
    assert_eq!(
        read_app_inspect_args(&json!({ "point": { "x": 10, "y": 20 } }), VP),
        Ok(AppInspectArgs { target: Some(AppInspectTarget::Point { x: 10.0, y: 20.0 }), limit: 1, picture: false })
    );
}

/// ts: a selector over 300 characters or with control characters refuses
#[test]
fn read_args_refuses_long_or_control_selector() {
    let long = "a".repeat(301);
    assert!(read_app_inspect_args(&json!({ "selector": long }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "h1\n" }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "h1\u{2028}" }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "   " }), VP).is_err());
}

/// ts: a point outside the viewport refuses
#[test]
fn read_args_refuses_point_outside_viewport() {
    assert!(read_app_inspect_args(&json!({ "point": { "x": -1, "y": 10 } }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "point": { "x": 1281, "y": 10 } }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "point": { "x": 10, "y": 801 } }), VP).is_err());
}

/// ts: limit is 1–5
#[test]
fn read_args_validates_limit_1_to_5() {
    assert!(read_app_inspect_args(&json!({ "selector": "h1", "limit": 0 }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "h1", "limit": 6 }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "selector": "h1", "limit": 1.5 }), VP).is_err());
    assert_eq!(read_app_inspect_args(&json!({ "selector": "h1", "limit": 5 }), VP).unwrap().limit, 5);
}

/// ts: parseAppInspectProbe refuses an answer over 64 KiB as unreadable, keeps at most 5 elements and reports invalid-selector
#[test]
fn parse_probe_refuses_oversize_caps_5_and_reports_invalid_selector() {
    let huge = "x".repeat(AppInspectLimits::RESULT_BYTES + 1);
    assert_eq!(parse_app_inspect_probe(Some(&huge)), Err(AppInspectProbeError::Unreadable));
    assert_eq!(parse_app_inspect_probe(None), Err(AppInspectProbeError::Unreadable));
    assert_eq!(
        parse_app_inspect_probe(Some(r#"{"error":"invalid-selector"}"#)),
        Err(AppInspectProbeError::InvalidSelector)
    );
    assert_eq!(parse_app_inspect_probe(Some(r#"{"error":"no-page"}"#)), Err(AppInspectProbeError::NoPage));

    let one = serde_json::json!({
        "selector": "div", "tag": "div", "text": "x",
        "rect": { "x": 0, "y": 0, "w": 10, "h": 10 },
        "values": { "width": 10, "height": 10 },
        "crumbs": ["body", "div"],
        "steps": { "parent": false, "child": false, "previous": false, "next": false },
        "ownText": true
    });
    let payload = serde_json::json!({ "matched": 8, "elements": vec![one; 8] }).to_string();
    let parsed = parse_app_inspect_probe(Some(&payload)).unwrap();
    assert_eq!(parsed.matched, 8);
    assert_eq!(parsed.elements.len(), 5);
}

/// ts: the probe reads the matches' values in the page, with each source
#[test]
fn probe_reads_values_and_source() {
    let target = AppInspectTarget::Selector("h1".to_owned());
    let script = app_inspect_probe_script(&target, 2, AppInspectLimits::RESULT_BYTES);
    assert!(validate_js_expression(&script).is_ok());

    let html = r#"<!doctype html><html><body><h1 id="title" style="font-size:32px;color:rgb(26, 28, 30)">Pricing</h1></body></html>"#;
    let page = JsPage::new(html, &format!("{ORIGIN}/pricing"));
    page.eval_void(
        r#"
        function Pricing() {}
        const comp = { type: Pricing, _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 9 } };
        const host = { type: "h1", return: comp };
        document.querySelector("h1").__reactFiber$test = host;
        "#,
    );

    let raw = run_real_probe(&page, &target, 2, AppInspectLimits::RESULT_BYTES);
    let parsed = parse_app_inspect_probe(Some(&raw)).unwrap();
    assert_eq!(parsed.matched, 1);
    assert_eq!(parsed.elements[0].selector, "#title");
    assert_eq!(parsed.elements[0].values.font.size, Some(32.0));
    assert_eq!(parsed.elements[0].source.as_ref().and_then(|s| s.component.as_deref()), Some("Pricing"));
    assert_eq!(parsed.elements[0].source.as_ref().and_then(|s| s.path.as_deref()), Some("src/Pricing.tsx"));
}

/// ts: the probe drops elements from the end to stay under its byte limit
#[test]
fn probe_drops_elements_from_end_under_byte_limit() {
    let html = r#"<!doctype html><html><body><p id="a">First</p><p id="b">Second</p><p id="c">Third</p></body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    let target = AppInspectTarget::Selector("p".to_owned());
    let full = run_real_probe(&page, &target, 3, AppInspectLimits::RESULT_BYTES);
    let tight_cap = full.len() / 2;
    let trimmed = run_real_probe(&page, &target, 3, tight_cap);
    assert!(trimmed.len() <= tight_cap);
    let parsed = parse_app_inspect_probe(Some(&trimmed)).unwrap();
    assert_eq!(parsed.matched, 3);
    assert!(parsed.elements.len() < 3);
}

/// ts: formatDesignInspectAnswer fences every page-reported string, prints only resolved sources and ends with the page-data line
#[test]
fn format_answer_fences_data_prints_only_resolved_sources_and_ends_with_page_data_line() {
    let frame = app_frame("f1", "/pricing");
    let mut el = sample_element(16.0);
    el.source = Some(DesignInspectSource {
        component: Some("Hero".to_owned()),
        owners: vec![],
        path: Some("unverified/from-page.tsx".to_owned()),
        line: Some(99),
        base: None,
    });
    let res = AppInspectResult {
        matched: 1,
        elements: vec![InspectedElementEntry {
            element: el,
            resolved: Some(ResolvedElementSource { path: "web/src/Hero.tsx".to_owned(), line: Some(10) }),
        }],
        token_set: None,
        picture: None,
        picture_error: None,
    };
    let ans = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector("#hero".to_owned())), &res, None);
    assert!(ans.contains("Page-reported element values"));
    assert!(ans.contains("web/src/Hero.tsx:10"));
    assert!(!ans.contains("unverified/from-page.tsx"));
    assert!(ans.ends_with(DESIGN_INSPECT_PAGE_DATA_LINE));
}

/// ts: no match answers in a sentence naming the route
#[test]
fn no_match_answers_naming_route() {
    let frame = app_frame("f1", "/pricing");
    let empty = AppInspectResult { matched: 0, elements: vec![], token_set: None, picture: None, picture_error: None };
    let by_sel =
        format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector(".missing".to_owned())), &empty, None);
    assert_eq!(by_sel, r#"Nothing matches ".missing" on /pricing."#);

    let by_pt = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Point { x: 10.0, y: 20.0 }), &empty, None);
    assert_eq!(by_pt, "Nothing is at (10, 20) on /pricing.");
}

/// ts: an element's 13px padding is listed in offScale with the nearest spacing token
#[test]
fn padding_13px_listed_in_off_scale_with_nearest_token() {
    let frame = app_frame("f1", "/pricing");
    let md = vec![DesignMdTokenWire {
        path: "spacing.md".to_owned(),
        kind: "dimension".to_owned(),
        value: "16px".to_owned(),
        parts: None,
    }];
    let tokens = AppInspectTokens { root_font_size: 16.0, vars: vec![], truncated: false };
    let set = app_inspect_token_set(Some(&md), Some(&tokens));
    let res = AppInspectResult {
        matched: 1,
        elements: vec![InspectedElementEntry { element: sample_element(13.0), resolved: None }],
        token_set: set,
        picture: None,
        picture_error: None,
    };
    let ans = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector("#hero".to_owned())), &res, None);
    assert!(ans.contains("\"offScale\""));
    assert!(ans.contains("\"padding.0\""));
    assert!(ans.contains("\"13px\""));
    assert!(ans.contains("\"spacing.md\""));
}

/// ts: a 16px padding has tokens padding.0 = spacing.md
#[test]
fn padding_16px_matches_spacing_md_token() {
    let frame = app_frame("f1", "/pricing");
    let md = vec![DesignMdTokenWire {
        path: "spacing.md".to_owned(),
        kind: "dimension".to_owned(),
        value: "16px".to_owned(),
        parts: None,
    }];
    let tokens = AppInspectTokens { root_font_size: 16.0, vars: vec![], truncated: false };
    let set = app_inspect_token_set(Some(&md), Some(&tokens));
    let res = AppInspectResult {
        matched: 1,
        elements: vec![InspectedElementEntry { element: sample_element(16.0), resolved: None }],
        token_set: set,
        picture: None,
        picture_error: None,
    };
    let ans = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector("#hero".to_owned())), &res, None);
    assert!(ans.contains(r#""padding.0": "spacing.md""#));
}

/// ts: token names from DESIGN.md sit inside the data fence
#[test]
fn design_md_token_names_sit_inside_data_fence() {
    let frame = app_frame("f1", "/pricing");
    let md = vec![DesignMdTokenWire {
        path: "spacing.brand-gap".to_owned(),
        kind: "dimension".to_owned(),
        value: "16px".to_owned(),
        parts: None,
    }];
    let tokens = AppInspectTokens { root_font_size: 16.0, vars: vec![], truncated: false };
    let set = app_inspect_token_set(Some(&md), Some(&tokens));
    let res = AppInspectResult {
        matched: 1,
        elements: vec![InspectedElementEntry { element: sample_element(16.0), resolved: None }],
        token_set: set,
        picture: None,
        picture_error: None,
    };
    let ans = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector("#hero".to_owned())), &res, None);
    let fence_start = ans.find("Page-reported element values").unwrap();
    let tok_pos = ans.find("spacing.brand-gap").unwrap();
    assert!(tok_pos > fence_start);
}

/// ts: a DESIGN.md token name with a bidi override or a line separator reaches the answer single-line (S11)
#[test]
fn bidi_or_line_separator_token_name_sanitized_single_line() {
    let frame = app_frame("f1", "/pricing");
    let md = vec![DesignMdTokenWire {
        path: "spacing.bad\u{202e}name\u{2028}break".to_owned(),
        kind: "dimension".to_owned(),
        value: "16px".to_owned(),
        parts: None,
    }];
    let tokens = AppInspectTokens { root_font_size: 16.0, vars: vec![], truncated: false };
    let set = app_inspect_token_set(Some(&md), Some(&tokens));
    let res = AppInspectResult {
        matched: 1,
        elements: vec![InspectedElementEntry { element: sample_element(16.0), resolved: None }],
        token_set: set,
        picture: None,
        picture_error: None,
    };
    let ans = format_design_inspect_answer(&frame, Some(&AppInspectTarget::Selector("#hero".to_owned())), &res, None);
    assert!(!ans.contains('\u{202e}'));
    assert!(!ans.contains('\u{2028}'));
}

/// ts: a probe whose tokens reply is malformed answers without token fields
#[test]
fn malformed_tokens_reply_omits_token_fields() {
    let payload = serde_json::json!({
        "matched": 1,
        "elements": [{
            "selector": "h1", "tag": "h1", "text": "Hi",
            "rect": { "x": 0, "y": 0, "w": 100, "h": 20 },
            "values": { "width": 100, "height": 20 },
            "crumbs": ["body", "h1"],
            "steps": { "parent": false, "child": false, "previous": false, "next": false },
            "ownText": true
        }],
        "tokens": { "vars": "not-an-array" }
    })
    .to_string();
    let parsed = parse_app_inspect_probe(Some(&payload)).unwrap();
    assert!(parsed.tokens.is_none());
    assert!(app_inspect_token_set(None, parsed.tokens.as_ref()).is_none());
}

/// ts: the frequency class is reported as source none
#[test]
fn single_element_inspect_reports_missing_class_as_none() {
    let tokens = AppInspectTokens {
        root_font_size: 16.0,
        vars: vec![AppCssVar { name: "--spacing-md".to_owned(), value: "16px".to_owned() }],
        truncated: false,
    };
    let set = app_inspect_token_set(None, Some(&tokens)).unwrap();
    assert_eq!(set.scales.spacing.source, TokenSource::CssVars);
    assert_eq!(set.scales.color.source, TokenSource::None);
    assert_eq!(set.scales.radius.source, TokenSource::None);
}

/// ts: the answer stays within the existing byte cap
#[test]
fn probe_answer_stays_within_byte_cap() {
    let html = r#"<!doctype html><html><body><h1 id="a">Title</h1></body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    let raw = run_real_probe(&page, &AppInspectTarget::Selector("h1".to_owned()), 1, AppInspectLimits::RESULT_BYTES);
    assert!(raw.len() <= AppInspectLimits::RESULT_BYTES);
    assert!(parse_app_inspect_probe(Some(&raw)).is_ok());
}

/// ts: 400 variables of 200 characters are trimmed to 16 KiB before any element is dropped
#[test]
fn tokens_400x200_trimmed_to_16kib_before_dropping_elements() {
    let page = JsPage::new(r#"<!doctype html><html><body><h1 id="a">Hi</h1></body></html>"#, ORIGIN);
    page.eval_void(
        r#"
        const decls = new Map();
        for (let i = 0; i < 400; i++) decls.set("--v" + i, "x".repeat(200));
        document._extraSheets.push(new CSSStyleSheet([new CSSStyleRule(":root", decls)]));
        "#,
    );

    let raw = run_real_probe(&page, &AppInspectTarget::Selector("h1".to_owned()), 1, AppInspectLimits::RESULT_BYTES);
    let parsed = parse_app_inspect_probe(Some(&raw)).unwrap();
    assert_eq!(parsed.elements.len(), 1, "element kept");
    let tokens = parsed.tokens.expect("tokens kept under 16 KiB");
    assert!(tokens.truncated);
    assert!(tokens.vars.len() < 400);
    let tok_bytes = serde_json::json!({
        "rootFontSize": tokens.root_font_size,
        "vars": tokens.vars.iter().map(|v| serde_json::json!({"name": v.name, "value": v.value})).collect::<Vec<_>>(),
        "truncated": tokens.truncated
    })
    .to_string()
    .len();
    assert!(tok_bytes <= AppInspectLimits::TOKENS_BYTES);
}

/// ts: the probe script carries the sheet walk, so it collects :root variables
#[test]
fn probe_collects_root_variables_via_sheet_walk() {
    let html = r#"<!doctype html><html><head><style>:root { --color-primary: #1b1c1e; --spacing-md: 16px; }</style></head><body><h1>Hi</h1></body></html>"#;
    let page = JsPage::new(html, ORIGIN);
    let raw = run_real_probe(&page, &AppInspectTarget::Selector("h1".to_owned()), 1, AppInspectLimits::RESULT_BYTES);
    let parsed = parse_app_inspect_probe(Some(&raw)).unwrap();
    let vars = parsed.tokens.expect("tokens").vars;
    assert!(vars.iter().any(|v| v.name == "--color-primary" && v.value == "#1b1c1e"));
    assert!(vars.iter().any(|v| v.name == "--spacing-md" && v.value == "16px"));
}

/// ts: F4: readAppInspectArgs accepts picture: true alone or with a single target, and refuses non-boolean picture
#[test]
fn f4_read_args_picture_combinations() {
    assert_eq!(
        read_app_inspect_args(&json!({ "picture": true }), VP),
        Ok(AppInspectArgs { target: None, limit: 1, picture: true })
    );
    assert_eq!(
        read_app_inspect_args(&json!({ "selector": "h1", "picture": true }), VP),
        Ok(AppInspectArgs { target: Some(AppInspectTarget::Selector("h1".to_owned())), limit: 1, picture: true })
    );
    assert!(read_app_inspect_args(&json!({ "picture": "yes" }), VP).is_err());
    assert!(read_app_inspect_args(&json!({ "picture": false }), VP).is_err());
}

/// ts: F4: inspectPictureTargetSize normalizes high-DPI captures to 1× without upscaling and fits within 1024×1280
#[test]
fn f4_inspect_picture_target_size_normalizes_hidpi_and_bounds() {
    // 2x Retina 1600x1200 of 800x600 viewport -> 800x600
    assert_eq!(
        inspect_picture_target_size(
            PixelSize { width: 1600, height: 1200 },
            PixelSize { width: 800, height: 600 },
            None
        ),
        PixelSize { width: 800, height: 600 }
    );
    // 1x 1280x800 fits within 1024x1280 -> scaled to 1024x640
    assert_eq!(
        inspect_picture_target_size(
            PixelSize { width: 1280, height: 800 },
            PixelSize { width: 1280, height: 800 },
            None
        ),
        PixelSize { width: 1024, height: 640 }
    );
    // Smaller OS-clamped capture is never upscaled
    assert_eq!(
        inspect_picture_target_size(
            PixelSize { width: 640, height: 400 },
            PixelSize { width: 1280, height: 800 },
            None
        ),
        PixelSize { width: 640, height: 400 }
    );
}

/// ts: F4: formatDesignInspectAnswer reports clipped captures by covered region and refuses linear full-viewport multipliers on aspect-ratio mismatch
#[test]
fn f4_format_clipped_and_unmappable_captures() {
    let frame = app_frame("f1", "/pricing");

    let clipped_layout = inspect_picture_layout(
        PixelSize { width: 1600, height: 1000 },
        PixelSize { width: 1280, height: 800 },
        None,
        Some(PixelSize { width: 800, height: 500 }),
    );
    assert!(clipped_layout.clipped);
    assert!(!clipped_layout.unmappable);
    assert_eq!(clipped_layout.covered, Some(PixelSize { width: 800, height: 500 }));

    let clipped_ans = format_design_inspect_answer(
        &frame,
        None,
        &AppInspectResult {
            matched: 0,
            elements: vec![],
            token_set: None,
            picture: Some(AppInspectPicture {
                data: "AA==".to_owned(),
                mime_type: "image/png",
                width: 800,
                height: 500,
                covered: Some(PixelSize { width: 800, height: 500 }),
                unmappable: false,
            }),
            picture_error: None,
        },
        None,
    );
    assert!(
        clipped_ans.contains("partial screenshot attached (800×500 PNG, covering only the top-left 800×500 CSS pixels")
    );

    // Aspect-ratio mismatch / unmappable
    let unmappable_layout = inspect_picture_layout(
        PixelSize { width: 900, height: 400 },
        PixelSize { width: 1280, height: 800 },
        None,
        None,
    );
    assert!(unmappable_layout.unmappable);
    assert_eq!(unmappable_layout.covered, None);
    let unmappable_ans = format_design_inspect_answer(
        &frame,
        None,
        &AppInspectResult {
            matched: 0,
            elements: vec![],
            token_set: None,
            picture: Some(AppInspectPicture {
                data: "AA==".to_owned(),
                mime_type: "image/png",
                width: 900,
                height: 400,
                covered: None,
                unmappable: true,
            }),
            picture_error: None,
        },
        None,
    );
    assert!(unmappable_ans.contains("coordinate mapping are unavailable"));
}

/// ts: F4: formatDesignInspectAnswer formats picture-only, target+picture, component card headers, scale hints, and picture errors
#[test]
fn f4_format_picture_only_target_component_scale_and_errors() {
    let mut comp_frame = app_frame("c1", "/");
    comp_frame.kind = DesignFrameKind::Component;
    comp_frame.component_file = Some("src/Button.tsx".to_owned());
    comp_frame.export_name = Some("PrimaryButton".to_owned());
    comp_frame.viewport = Some(AppViewport { width: 400, height: 240 });

    let pic_only = format_design_inspect_answer(
        &comp_frame,
        None,
        &AppInspectResult {
            matched: 0,
            elements: vec![],
            token_set: None,
            picture: Some(AppInspectPicture {
                data: "AA==".to_owned(),
                mime_type: "image/png",
                width: 400,
                height: 240,
                covered: Some(PixelSize { width: 400, height: 240 }),
                unmappable: false,
            }),
            picture_error: None,
        },
        None,
    );
    assert!(pic_only.contains("src/Button.tsx#PrimaryButton at 400×240"));
    assert!(pic_only.contains("Fresh 1× screenshot attached (400×240 PNG)."));

    // Scaled hint (1024x640 of 1280x800 = 80%, scale 1.25)
    let app = app_frame("f1", "/pricing");
    let scaled = format_design_inspect_answer(
        &app,
        Some(&AppInspectTarget::Selector("#hero".to_owned())),
        &AppInspectResult {
            matched: 1,
            elements: vec![InspectedElementEntry { element: sample_element(16.0), resolved: None }],
            token_set: None,
            picture: Some(AppInspectPicture {
                data: "AA==".to_owned(),
                mime_type: "image/png",
                width: 1024,
                height: 640,
                covered: Some(PixelSize { width: 1280, height: 800 }),
                unmappable: false,
            }),
            picture_error: None,
        },
        None,
    );
    assert!(scaled.contains("scaled to 80% of the 1280×800 viewport; multiply image coordinates by 1.25"));

    // Picture errors
    for (err, expected) in [
        (AppInspectPictureError::TooLarge, "exceeded the 512 KiB size limit"),
        (AppInspectPictureError::NotMounted, "component card had not mounted"),
        (AppInspectPictureError::Failed, "frame could not be captured"),
    ] {
        let msg = format_design_inspect_answer(
            &app,
            None,
            &AppInspectResult {
                matched: 0,
                elements: vec![],
                token_set: None,
                picture: None,
                picture_error: Some(err),
            },
            None,
        );
        assert!(msg.contains(expected), "{msg}");
    }
}
