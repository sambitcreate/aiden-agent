//! port-of: renderer/shared/design-canvas/app-frame.test.ts

use std::collections::{HashMap, HashSet};

use aiden_design_core::app_frame::{
    APP_FRAME_SANDBOX, AppFrameNameError, AppResizeSide, AppViewport, AppViewportUpdate, DESIGN_FRAME_HEADER_PX,
    EdgeResizeBounds, EdgeResizeDrag, EdgeResizeFrame, app_edge_bounds, app_edge_resize, app_frame_allow,
    app_frame_box, app_frame_name, app_source_path, is_app_root, is_app_route, is_app_source_path,
    parse_app_frame_name, round_app_scale, with_app_viewport,
};
use aiden_design_core::app_frame_events::{
    AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent, DesignAppFrameMountError, DesignAppFrameMountResult,
    parse_design_app_frame_event, parse_design_app_frame_mount_result,
};
use aiden_design_core::schema::{DesignFrameKind, can_design_guide, design_min_size, is_design_printable};
use aiden_json::{Value, json};

const WIDE: EdgeResizeFrame = EdgeResizeFrame {
    x: 0.0,
    y: 0.0,
    w: 640.0,
    h: 436.0,
    viewport: Some(AppViewport { width: 1280, height: 800 }),
    scale: Some(0.5),
};

/// ts: isAppRoute accepts paths from the app's own origin and refuses everything else
#[test]
fn is_app_route_accepts_same_origin_paths_and_refuses_everything_else() {
    for route in ["/", "/pricing", "/blog/hello-world?x=1"] {
        assert!(is_app_route(route), "{route}");
    }
    let too_long = format!("/{}", "a".repeat(2048));
    for bad in [
        "",
        "pricing",
        "//evil.com",
        "/\\evil",
        "http://x/",
        "/a\nb",
        "/a\u{202e}b",
        "/a\u{200b}b",
        &too_long,
        "/a#frag",
    ] {
        assert!(!is_app_route(bad), "{bad:?}");
    }
    assert!(is_app_route(&format!("/{}", "a".repeat(2047))));
}

/// ts: isAppRoot accepts the workspace folder and plain relative folders
#[test]
fn is_app_root_accepts_workspace_folder_and_plain_relative_folders() {
    for root in [".", "web", "apps/site"] {
        assert!(is_app_root(root), "{root}");
    }
    for bad in ["..", "./web", "/abs", "web/../x", "a\\b", "", "web/", ".hidden"] {
        assert!(!is_app_root(bad), "{bad:?}");
    }
}

/// ts: appFrameBox is the viewport times the scale, rounded, plus the title row
#[test]
fn app_frame_box_is_viewport_times_scale_rounded_plus_title_row() {
    assert_eq!(app_frame_box(AppViewport { width: 1280, height: 800 }, 0.5), (640, 400 + DESIGN_FRAME_HEADER_PX));
    assert_eq!(app_frame_box(AppViewport { width: 1333, height: 777 }, 0.3333), (444, 259 + DESIGN_FRAME_HEADER_PX));
}

/// ts: roundAppScale keeps 4 decimals
#[test]
fn round_app_scale_keeps_4_decimals() {
    assert_eq!(round_app_scale(0.333333), 0.3333);
    assert_eq!(round_app_scale(0.66666), 0.6667);
    assert_eq!(round_app_scale(2.0), 2.0);
}

/// ts: the iframe name round-trips and refuses anything else
#[test]
fn the_iframe_name_round_trips_and_refuses_anything_else() {
    let token = "Zx9_a-Q2w3e4r5t6y7u8";
    let name = app_frame_name("frame-1", token).unwrap();
    assert_eq!(parse_app_frame_name(&name), Some(("frame-1".into(), token.into())));
    assert_eq!(parse_app_frame_name(&format!("aiden-design:frame-1:{token}")), None);
    assert_eq!(parse_app_frame_name(&format!("aiden-app:frame-1:{token}:extra")), None);
    assert_eq!(parse_app_frame_name(&format!("aiden-app:{}:{token}", "f".repeat(129))), None);
    assert_eq!(parse_app_frame_name("aiden-app:frame-1:short"), None);
    assert_eq!(parse_app_frame_name(&format!("aiden-app::{token}")), None);
    assert_eq!(parse_app_frame_name(""), None);
    assert_eq!(app_frame_name("frame:1", token), Err(AppFrameNameError::InvalidFrameId));
}

/// ts: appSourcePath gives the module path relative to the frame's origin, or null
#[test]
fn app_source_path_gives_module_path_relative_to_origin_or_null() {
    let origin = "http://127.0.0.1:5173";
    assert_eq!(app_source_path(origin, &format!("{origin}/src/A.tsx?t=1")).as_deref(), Some("src/A.tsx"));
    assert_eq!(app_source_path(origin, &format!("{origin}/src/pages/Home.tsx")).as_deref(), Some("src/pages/Home.tsx"));
    for url in [
        format!("{origin}/@fs/Users/me/x.tsx"),
        format!("{origin}/node_modules/react/index.js"),
        format!("{origin}/@id/virtual:x"),
        "http://127.0.0.1:9999/src/A.tsx".into(),
        format!("{origin}/src/../../etc/passwd"),
        format!("{origin}/src/%2e%2e/x.ts"),
        format!("{origin}/"),
        "not a url".into(),
    ] {
        assert_eq!(app_source_path(origin, &url), None, "{url}");
    }
}

/// ts: isAppSourcePath accepts only bounded relative POSIX paths
#[test]
fn is_app_source_path_accepts_only_bounded_relative_posix_paths() {
    assert!(is_app_source_path("src/A.tsx"));
    let too_long = "x".repeat(513);
    for bad in [
        "/src/A.tsx",
        "../x",
        "src/../x",
        "@fs/x",
        "node_modules/x",
        "src/A.tsx?x",
        "src/A.tsx#y",
        "a\\b",
        &too_long,
        "",
    ] {
        assert!(!is_app_source_path(bad), "{bad}");
    }
}

/// ts: isAppSourcePath refuses node_modules anywhere, hidden segments and colons
#[test]
fn is_app_source_path_refuses_node_modules_hidden_segments_and_colons() {
    for bad in [
        "design-app/node_modules/react/index.js",
        "web/node_modules/x",
        ".env",
        ".git/config",
        "src/.secret/x.tsx",
        "ws:src/App.tsx",
        "c:/x.tsx",
        "NODE_MODULES/react/index.js",
        "web/Node_Modules/x/a.js",
    ] {
        assert!(!is_app_source_path(bad), "{bad}");
    }
    assert!(is_app_source_path("app/(marketing)/page.tsx"));
}

/// ts: the sandbox grants scripts, same-origin and forms, and nothing else
#[test]
fn the_sandbox_grants_scripts_same_origin_and_forms_and_nothing_else() {
    let actual: HashSet<&str> = APP_FRAME_SANDBOX.split(' ').collect();
    let expected: HashSet<&str> = HashSet::from(["allow-scripts", "allow-same-origin", "allow-forms"]);
    assert_eq!(actual, expected);
}

/// ts: the allow list turns every powerful feature off
#[test]
fn the_allow_list_turns_every_powerful_feature_off() {
    let allow = app_frame_allow();
    let entries: HashMap<&str, String> = allow
        .split(';')
        .map(|entry| {
            let mut parts = entry.split_whitespace();
            let feature = parts.next().unwrap();
            let val = parts.collect::<Vec<_>>().join(" ");
            (feature, val)
        })
        .collect();
    for feature in [
        "camera",
        "microphone",
        "geolocation",
        "display-capture",
        "clipboard-read",
        "clipboard-write",
        "payment",
        "usb",
        "serial",
        "hid",
        "bluetooth",
        "midi",
        "publickey-credentials-get",
        "publickey-credentials-create",
        "screen-wake-lock",
        "xr-spatial-tracking",
        "picture-in-picture",
        "fullscreen",
        "window-management",
        "local-fonts",
        "idle-detection",
        "storage-access",
        "web-share",
        "otp-credentials",
        "identity-credentials-get",
        "direct-sockets",
        "autoplay",
        "focus-without-user-activation",
    ] {
        assert_eq!(entries.get(feature).map(String::as_str), Some("'none'"), "{feature}");
    }
    assert!(entries.values().all(|v| v == "'none'"));
}

/// ts: an app frame isn't printable, takes layout guides, and its smallest box is 10
#[test]
fn an_app_frame_isnt_printable_takes_guides_and_min_size_is_10() {
    assert!(!is_design_printable(DesignFrameKind::App));
    assert!(can_design_guide(DesignFrameKind::App));
    assert_eq!(design_min_size(DesignFrameKind::App), 10.0);
}

/// ts: parseDesignAppFrameEvent keeps only well-formed events from main
#[test]
fn parse_design_app_frame_event_keeps_only_well_formed_events() {
    let fid = "frame-1";
    let tok = "abcdefghijklmnop";
    assert_eq!(
        parse_design_app_frame_event(Some(&json!({
            "kind": "blocked",
            "frameId": fid,
            "mountToken": tok,
            "count": 3,
            "hosts": ["example.com", 7, "x".repeat(254)]
        }))),
        Some(DesignAppFrameEvent::Blocked {
            frame_id: fid.into(),
            mount_token: tok.into(),
            count: 3,
            hosts: vec!["example.com".into()],
        })
    );
    let thirty: Vec<String> = (0..30).map(|i| format!("h{i}")).collect();
    let many = parse_design_app_frame_event(Some(&json!({
        "kind": "blocked",
        "frameId": fid,
        "mountToken": tok,
        "count": 40,
        "hosts": thirty
    })));
    assert!(matches!(many, Some(DesignAppFrameEvent::Blocked { hosts, .. }) if hosts.len() == 20));
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "blocked", "frameId": fid, "mountToken": tok, "count": 0, "hosts": []})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "blocked", "frameId": fid, "mountToken": tok, "count": 1.5, "hosts": []})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "navigation-refused", "frameId": fid, "mountToken": tok, "url": "https://example.com/"})
        )),
        Some(DesignAppFrameEvent::NavigationRefused {
            frame_id: fid.into(),
            mount_token: tok.into(),
            url: "https://example.com/".into(),
        })
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "navigation-restore", "frameId": fid, "mountToken": tok, "url": "ignored"})
        )),
        Some(DesignAppFrameEvent::NavigationRestore { frame_id: fid.into(), mount_token: tok.into() })
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "navigation-restore", "frameId": fid, "mountToken": "short"})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "navigation-refused", "frameId": fid, "mountToken": tok, "url": "x".repeat(2049)})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "dialog-suppressed", "frameId": fid, "mountToken": tok, "dialog": "alert"})
        )),
        Some(DesignAppFrameEvent::DialogSuppressed {
            frame_id: fid.into(),
            mount_token: tok.into(),
            dialog: AppFrameDialogKind::Alert,
        })
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "dialog-suppressed", "frameId": fid, "mountToken": tok, "dialog": "open"})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "blocked", "frameId": "a b", "mountToken": tok, "count": 1, "hosts": []})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "blocked", "frameId": "a", "mountToken": "short", "count": 1, "hosts": []})
        )),
        None
    );
    assert_eq!(parse_design_app_frame_event(Some(&json!({"kind": "other", "frameId": fid, "mountToken": tok}))), None);
    assert_eq!(parse_design_app_frame_event(Some(&Value::Null)), None);
}

/// ts: load-failed keeps a network code from -1000 to -1 except -3, and an http status from 400 to 599
#[test]
fn load_failed_keeps_valid_network_codes_and_http_statuses() {
    let fid = "frame-1";
    let tok = "abcdefghijklmnop";
    for code in [-1, -102, -7, -1000] {
        assert_eq!(
            parse_design_app_frame_event(Some(
                &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "network", "code": code})
            )),
            Some(DesignAppFrameEvent::LoadFailed {
                frame_id: fid.into(),
                mount_token: tok.into(),
                failure: AppFrameLoadFailure::Network { code },
            })
        );
    }
    for code in [-3.0, 0.0, 1.0, -1001.0, -1.5] {
        assert_eq!(
            parse_design_app_frame_event(Some(
                &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "network", "code": code})
            )),
            None,
            "{code}"
        );
    }
    for status in [400, 404, 500, 599] {
        assert_eq!(
            parse_design_app_frame_event(Some(
                &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "http", "status": status})
            )),
            Some(DesignAppFrameEvent::LoadFailed {
                frame_id: fid.into(),
                mount_token: tok.into(),
                failure: AppFrameLoadFailure::Http { status },
            })
        );
    }
    for status in [200.0, 399.0, 600.0, 404.5] {
        assert_eq!(
            parse_design_app_frame_event(Some(
                &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "http", "status": status})
            )),
            None,
            "{status}"
        );
    }
}

/// ts: a load-failed with both code and status, or a string code, is null
#[test]
fn a_load_failed_with_both_code_and_status_or_string_code_is_null() {
    let fid = "frame-1";
    let tok = "abcdefghijklmnop";
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "network", "code": -102, "status": 500})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "http", "code": -102, "status": 500})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "network", "code": "-102"})
        )),
        None
    );
    assert_eq!(
        parse_design_app_frame_event(Some(
            &json!({"kind": "load-failed", "frameId": fid, "mountToken": tok, "reason": "dns", "code": -102})
        )),
        None
    );
}

/// ts: parseDesignAppFrameMountResult accepts a loopback origin or a known error
#[test]
fn parse_design_app_frame_mount_result_accepts_loopback_origin_or_known_error() {
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"origin": "http://127.0.0.1:5173"}))),
        DesignAppFrameMountResult::Ok { origin: "http://127.0.0.1:5173".into(), card_path: None }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"origin": "http://[::1]:5173"}))),
        DesignAppFrameMountResult::Ok { origin: "http://[::1]:5173".into(), card_path: None }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"origin": "https://example.com"}))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"origin": "http://127.0.0.1:5173/x"}))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"error": "too-many-frames"}))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::TooManyFrames }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({"error": "nope"}))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(None),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
}

/// ts: a right-edge drag changes the viewport width and keeps the scale
#[test]
fn a_right_edge_drag_changes_viewport_width_and_keeps_scale() {
    let next =
        app_edge_resize(WIDE, AppResizeSide::Right, EdgeResizeDrag { w: Some(590.0), ..Default::default() }, 8000);
    assert_eq!(next.viewport, AppViewport { width: 1180, height: 800 });
    assert_eq!((next.x, next.y, next.w, next.h), (0.0, 0.0, 590.0, 436.0));
}

/// ts: a left-edge drag keeps the right edge fixed
#[test]
fn a_left_edge_drag_keeps_the_right_edge_fixed() {
    let mut frame = WIDE;
    frame.x = 100.0;
    let next = app_edge_resize(
        frame,
        AppResizeSide::Left,
        EdgeResizeDrag { x: Some(150.0), w: Some(590.0), ..Default::default() },
        8000,
    );
    assert_eq!(next.x + next.w, 740.0);
    assert_eq!(next.viewport.width, 1180);
}

/// ts: a bottom-edge drag changes the height less the title row, and a top drag keeps the bottom
#[test]
fn bottom_and_top_edge_drags_reflow_height() {
    let bottom =
        app_edge_resize(WIDE, AppResizeSide::Bottom, EdgeResizeDrag { h: Some(336.0), ..Default::default() }, 8000);
    assert_eq!(bottom.viewport, AppViewport { width: 1280, height: 600 });
    assert_eq!(bottom.h, 336.0);
    let mut frame = WIDE;
    frame.y = 50.0;
    let top = app_edge_resize(
        frame,
        AppResizeSide::Top,
        EdgeResizeDrag { y: Some(150.0), h: Some(336.0), ..Default::default() },
        8000,
    );
    assert_eq!(top.y + top.h, 50.0 + 436.0);
}

/// ts: an edge drag stops at 200 and at the box limit
#[test]
fn an_edge_drag_stops_at_200_and_at_the_box_limit() {
    let mut frame = WIDE;
    frame.x = 100.0;
    let narrow = app_edge_resize(
        frame,
        AppResizeSide::Left,
        EdgeResizeDrag { x: Some(700.0), w: Some(10.0), ..Default::default() },
        8000,
    );
    assert_eq!(narrow.viewport.width, 200);
    assert_eq!(narrow.w, 100.0);
    assert_eq!(narrow.x + narrow.w, 740.0);

    let big = EdgeResizeFrame {
        x: 0.0,
        y: 0.0,
        w: 2560.0,
        h: 1636.0,
        viewport: Some(AppViewport { width: 1280, height: 800 }),
        scale: Some(2.0),
    };
    let wide =
        app_edge_resize(big, AppResizeSide::Right, EdgeResizeDrag { w: Some(9000.0), ..Default::default() }, 8000);
    assert_eq!(wide.viewport.width, 4000);
    assert!(wide.w <= 8000.0);
    let tall =
        app_edge_resize(big, AppResizeSide::Bottom, EdgeResizeDrag { h: Some(9000.0), ..Default::default() }, 8000);
    assert!(tall.h <= 8000.0 && tall.viewport.height <= 4000);
    assert_eq!(tall.viewport.height, (8000 - DESIGN_FRAME_HEADER_PX) / 2);
}

// rust-only: edge resize preserves fractional frame positions without snapping
#[test]
fn edge_resize_preserves_fractional_frame_positions() {
    let frame = EdgeResizeFrame {
        x: 100.5,
        y: 50.25,
        w: 640.0,
        h: 436.0,
        viewport: Some(AppViewport { width: 1280, height: 800 }),
        scale: Some(0.5),
    };
    let right =
        app_edge_resize(frame, AppResizeSide::Right, EdgeResizeDrag { w: Some(590.0), ..Default::default() }, 8000);
    assert_eq!((right.x, right.y, right.w, right.h), (100.5, 50.25, 590.0, 436.0));
    let left =
        app_edge_resize(frame, AppResizeSide::Left, EdgeResizeDrag { w: Some(590.0), ..Default::default() }, 8000);
    assert_eq!(left.x, 150.5);
    assert_eq!(left.x + left.w, frame.x + frame.w);
    let top = app_edge_resize(frame, AppResizeSide::Top, EdgeResizeDrag { h: Some(336.0), ..Default::default() }, 8000);
    assert_eq!(top.y, 150.25);
    assert_eq!(top.y + top.h, frame.y + frame.h);
}

/// ts: edge bounds match the viewport limits
#[test]
fn edge_bounds_match_the_viewport_limits() {
    assert_eq!(
        app_edge_bounds(0.5, 10, 8000),
        EdgeResizeBounds { min_width: 100, max_width: 2000, min_height: 136, max_height: 2036 }
    );
    assert_eq!(
        app_edge_bounds(2.0, 10, 8000),
        EdgeResizeBounds { min_width: 400, max_width: 8000, min_height: 436, max_height: 8000 }
    );
}

/// ts: withAppViewport keeps the scale when the box fits and shrinks it when not
#[test]
fn with_app_viewport_keeps_or_shrinks_scale() {
    let kept = with_app_viewport(Some(0.5), AppViewport { width: 768, height: 1024 }, 8000);
    assert_eq!(
        kept,
        AppViewportUpdate {
            viewport: AppViewport { width: 768, height: 1024 },
            scale: 0.5,
            w: 384,
            h: 512 + DESIGN_FRAME_HEADER_PX,
        }
    );
    let shrunk = with_app_viewport(Some(2.0), AppViewport { width: 4000, height: 4000 }, 8000);
    assert!(shrunk.scale < 2.0);
    assert!(shrunk.w <= 8000 && shrunk.h <= 8000);
    assert_eq!((shrunk.w, shrunk.h), app_frame_box(AppViewport { width: 4000, height: 4000 }, shrunk.scale));
    assert_eq!(with_app_viewport(None, AppViewport { width: 390, height: 844 }, 8000).scale, 0.5);
}

/// ts: 6a (m-B): parseDesignAppFrameMountResult preserves valid cardPath and rejects malformed cardPath
#[test]
fn parse_design_app_frame_mount_result_preserves_valid_and_rejects_malformed_card_path() {
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({
            "origin": "http://127.0.0.1:5174",
            "cardPath": "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary"
        }))),
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".into(),
            card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".into()),
        }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({
            "origin": "http://127.0.0.1:5174",
            "cardPath": "/not-a-card"
        }))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
    assert_eq!(
        parse_design_app_frame_mount_result(Some(&json!({
            "origin": "http://127.0.0.1:5174",
            "cardPath": 123
        }))),
        DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
    );
}
