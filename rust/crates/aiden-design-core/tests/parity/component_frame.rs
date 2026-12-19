//! port-of: renderer/shared/design-canvas/component-frame.test.ts

use aiden_design_core::app_frame::{
    AppResizeSide, AppViewport, AppViewportUpdate, DESIGN_FRAME_HEADER_PX, EdgeResizeDrag, EdgeResizeFrame,
};
use aiden_design_core::component_frame::{
    COMPONENT_SIZE_PRESETS, ComponentFrameLimits, component_card_key, component_card_path, component_edge_bounds,
    component_edge_resize, component_frame_box, component_resize_scale, is_component_canvas_file,
    is_component_card_key, is_component_card_path, is_component_export_name, with_component_viewport,
};

/// ts: isComponentCanvasFile accepts app-relative *.canvas.{tsx,jsx} and refuses everything else
#[test]
fn is_component_canvas_file_accepts_app_relative_and_refuses_everything_else() {
    for ok in ["Button.canvas.tsx", "src/Button.canvas.tsx", "src/ui/Card.canvas.jsx", "a/b/c/Badge_2.canvas.tsx"] {
        assert!(is_component_canvas_file(ok), "{ok}");
    }
    let long = format!("{}.canvas.tsx", "a".repeat(250));
    let refused = [
        "",
        "Button.tsx",
        "Button.canvas.ts",
        "Button.canvas.js",
        ".hidden/Button.canvas.tsx",
        ".aiden/Button.canvas.tsx",
        "node_modules/x/Button.canvas.tsx",
        "src/NODE_MODULES/Button.canvas.tsx",
        "../Button.canvas.tsx",
        "src/../Button.canvas.tsx",
        "/abs/Button.canvas.tsx",
        "a\\b.canvas.tsx",
        "a:b.canvas.tsx",
        "a?b.canvas.tsx",
        "a#b.canvas.tsx",
        &long,
    ];
    for bad in refused {
        assert!(!is_component_canvas_file(bad), "{bad:?}");
    }
}

/// ts: isComponentExportName accepts uppercase JS identifiers up to 64 chars and refuses everything else
#[test]
fn is_component_export_name_accepts_uppercase_js_identifiers_up_to_64_chars() {
    let max_ok = format!("A{}", "b".repeat(63));
    for ok in ["Primary", "Card_2", "A", "Button$1", &max_ok] {
        assert!(is_component_export_name(ok), "{ok}");
    }
    let too_long = format!("A{}", "b".repeat(64));
    for bad in ["", "default", "primary", "meta", "_Hidden", "$Comp", "1Bad", "A B", "A-B", &too_long] {
        assert!(!is_component_export_name(bad), "{bad:?}");
    }
}

/// ts: componentCardKey and isComponentCardKey round-trip and enforce NUL parts and length cap
#[test]
fn component_card_key_round_trips_and_enforces_nul_parts_and_length_cap() {
    let key = component_card_key("apps/web", "src/Button.canvas.tsx", "Primary");
    assert_eq!(key, "apps/web\0src/Button.canvas.tsx\0Primary");
    assert!(is_component_card_key(&key));
    assert!(is_component_card_key(&component_card_key(".", "Button.canvas.tsx", "Secondary")));
    let too_long = format!("{}\0Button.canvas.tsx\0Primary", "a".repeat(590));
    for bad in [
        "",
        "apps/web\0src/Button.canvas.tsx",
        "apps/web\0src/Button.canvas.tsx\0Primary\0extra",
        "../web\0src/Button.canvas.tsx\0Primary",
        "apps/web\0src/Button.tsx\0Primary",
        "apps/web\0src/Button.canvas.tsx\0primary",
        &too_long,
    ] {
        assert!(!is_component_card_key(bad), "{bad:?}");
    }
}

/// ts: componentCardPath and isComponentCardPath encode and validate /__aiden/card URLs
#[test]
fn component_card_path_encodes_and_validates_card_urls() {
    let card_path = component_card_path("src/ui/Button.canvas.tsx", "Primary");
    assert_eq!(card_path, "/__aiden/card?file=src%2Fui%2FButton.canvas.tsx&export=Primary");
    assert!(is_component_card_path(&card_path));
    for bad in [
        "",
        "/__aiden/card",
        "/__aiden/card?file=src/Button.tsx&export=Primary",
        "/__aiden/card?file=src/Button.canvas.tsx&export=primary",
        "/__aiden/card?file=../Button.canvas.tsx&export=Primary",
        "/__aiden/card?file=src/Button.canvas.tsx&export=Primary&extra=1",
        "/other?file=src/Button.canvas.tsx&export=Primary",
        "/__aiden/card?file=src/Button.canvas.tsx&export=Primary#frag",
        "//evil.com/__aiden/card?file=Button.canvas.tsx&export=Primary",
    ] {
        assert!(!is_component_card_path(bad), "{bad:?}");
    }
}

/// ts: componentFrameBox, presets, edge resize and corner resize clamp to 120x80..4000x4000
#[test]
fn component_frame_box_presets_edge_and_corner_resize_clamp() {
    assert_eq!(COMPONENT_SIZE_PRESETS.len(), 4);
    assert_eq!(component_frame_box(AppViewport { width: 400, height: 240 }, 1.0), (400, 240 + DESIGN_FRAME_HEADER_PX));
    assert_eq!(component_frame_box(AppViewport { width: 400, height: 240 }, 0.5), (200, 120 + DESIGN_FRAME_HEADER_PX));

    let frame = EdgeResizeFrame {
        x: 100.0,
        y: 50.0,
        w: 400.0,
        h: (240 + DESIGN_FRAME_HEADER_PX) as f64,
        viewport: Some(AppViewport { width: 400, height: 240 }),
        scale: Some(1.0),
    };
    let narrow = component_edge_resize(
        frame,
        AppResizeSide::Right,
        EdgeResizeDrag { w: Some(60.0), ..Default::default() },
        8000,
    );
    assert_eq!(narrow.viewport.width, ComponentFrameLimits::MIN_WIDTH);
    assert_eq!(narrow.w, 120.0);
    assert_eq!(narrow.x, 100.0);

    let short =
        component_edge_resize(frame, AppResizeSide::Top, EdgeResizeDrag { h: Some(20.0), ..Default::default() }, 8000);
    assert_eq!(short.viewport.height, ComponentFrameLimits::MIN_HEIGHT);
    assert_eq!(short.h, (80 + DESIGN_FRAME_HEADER_PX) as f64);
    assert_eq!(short.y + short.h, frame.y + frame.h, "top edge drag keeps bottom fixed");

    let bounds = component_edge_bounds(1.0, 4, 8000);
    assert_eq!(bounds.min_width, 120);
    assert_eq!(bounds.min_height, 80 + DESIGN_FRAME_HEADER_PX);

    let resized = with_component_viewport(frame.scale, AppViewport { width: 280, height: 160 }, 8000);
    assert_eq!(
        resized,
        AppViewportUpdate {
            viewport: AppViewport { width: 280, height: 160 },
            scale: 1.0,
            w: 280,
            h: 160 + DESIGN_FRAME_HEADER_PX,
        }
    );

    assert_eq!(component_resize_scale(Some(AppViewport { width: 400, height: 240 }), Some(800.0), None, 8000), 2.0);
}
