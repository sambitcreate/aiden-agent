//! port-of: renderer/design/app-viewport-ruler.test.tsx

use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_feature_design_mode::frame_helpers::app_viewport_ruler::{
    AppViewportRulerProps, app_viewport_ruler, compute_viewport_ruler,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

use crate::all_texts;

struct RulerState {
    side: AppResizeMode,
    viewport: AppViewport,
    scale: f64,
    zoom: f64,
    breakpoints: Vec<i64>,
}

fn render_ruler(state: &RulerState, _cx: &mut Cx<RulerState>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    let props = AppViewportRulerProps {
        side: state.side,
        viewport: state.viewport,
        scale: state.scale,
        zoom: state.zoom,
        breakpoints: &state.breakpoints,
    };
    app_viewport_ruler(&props, &p, &t)
}

fn mount_ruler(state: RulerState) -> Harness<RulerState> {
    let mut h = Harness::mount(state, render_ruler, (900.0, 120.0), true);
    h.settle();
    h
}

/// ts: the readout shows width × height
#[test]
fn readout_shows_width_by_height() {
    let h = mount_ruler(RulerState {
        side: AppResizeMode::Right,
        viewport: AppViewport { width: 1180, height: 800 },
        scale: 0.5,
        zoom: 1.0,
        breakpoints: vec![],
    });
    assert_eq!(all_texts(&h).join(""), "1180 × 800");
}

/// ts: ticks sit at breakpoint × scale × zoom from the fixed edge
#[test]
fn ticks_sit_at_breakpoint_times_scale_times_zoom_from_fixed_edge() {
    let mut h = mount_ruler(RulerState {
        side: AppResizeMode::Right,
        viewport: AppViewport { width: 1280, height: 800 },
        scale: 0.5,
        zoom: 1.0,
        breakpoints: vec![640, 768, 1024],
    });

    let layout1 = compute_viewport_ruler(&AppViewportRulerProps {
        side: h.state().side,
        viewport: h.state().viewport,
        scale: h.state().scale,
        zoom: h.state().zoom,
        breakpoints: &h.state().breakpoints,
    });
    assert_eq!(
        layout1.ticks.iter().map(|t| (t.width, t.offset_px, t.from_right)).collect::<Vec<_>>(),
        vec![(640, 320, false), (768, 384, false), (1024, 512, false)]
    );
    assert!(h.by_key("app-viewport-tick-640").is_some());
    assert!(h.by_key("app-viewport-tick-768").is_some());
    assert!(h.by_key("app-viewport-tick-1024").is_some());
    let track_rect = h.by_key("app-viewport-track").expect("track").info.rect;
    let track_x = track_rect[0];
    assert_eq!(h.by_key("app-viewport-tick-640").expect("tick 640").info.rect[0] - track_x, 320.0);
    assert_eq!(h.by_key("app-viewport-tick-768").expect("tick 768").info.rect[0] - track_x, 384.0);
    assert_eq!(h.by_key("app-viewport-tick-1024").expect("tick 1024").info.rect[0] - track_x, 512.0);
    assert_eq!(h.by_key("app-viewport-tick-640").expect("tick 640").info.rect[3], 8.0);
    assert_eq!(track_rect[3], 20.0);
    // Each labelled tick's label must be horizontally centred on its tick x (matching CSS translateX(-50%)).
    for width in [640, 768, 1024] {
        let tick_rect = h.by_key(&format!("app-viewport-tick-{width}")).expect("tick").info.rect;
        let label_rect = h.by_key(&format!("app-viewport-tick-label-{width}")).expect("label").info.rect;
        let label_center_x = label_rect[0] + label_rect[2] * 0.5;
        let tick_x = tick_rect[0];
        assert!(
            (label_center_x - tick_x).abs() <= 1.0,
            "tick {width} label center {label_center_x} should match tick x {tick_x} (label rect {label_rect:?})"
        );
    }

    h.update(|s, _| s.zoom = 0.5);
    h.settle();
    let layout2 = compute_viewport_ruler(&AppViewportRulerProps {
        side: h.state().side,
        viewport: h.state().viewport,
        scale: h.state().scale,
        zoom: h.state().zoom,
        breakpoints: &h.state().breakpoints,
    });
    assert_eq!(layout2.ticks.iter().map(|t| t.offset_px).collect::<Vec<_>>(), vec![160, 192, 256]);
    let track_x2 = h.by_key("app-viewport-track").expect("track").info.rect[0];
    assert_eq!(h.by_key("app-viewport-tick-640").expect("tick 640").info.rect[0] - track_x2, 160.0);
    assert_eq!(h.by_key("app-viewport-tick-768").expect("tick 768").info.rect[0] - track_x2, 192.0);
    assert_eq!(h.by_key("app-viewport-tick-1024").expect("tick 1024").info.rect[0] - track_x2, 256.0);

    // A left drag keeps the right edge, so it measures from there.
    h.update(|s, _| {
        s.side = AppResizeMode::Left;
        s.zoom = 1.0;
    });
    h.settle();
    let layout3 = compute_viewport_ruler(&AppViewportRulerProps {
        side: h.state().side,
        viewport: h.state().viewport,
        scale: h.state().scale,
        zoom: h.state().zoom,
        breakpoints: &h.state().breakpoints,
    });
    assert_eq!(
        layout3.ticks.iter().map(|t| (t.offset_px, t.from_right)).collect::<Vec<_>>(),
        vec![(320, true), (384, true), (512, true)]
    );
    let track_x3 = h.by_key("app-viewport-track").expect("track").info.rect[0];
    // Track width is 640; measured from right edge -> 640 - 320 = 320, 640 - 384 = 256, 640 - 512 = 128.
    assert_eq!(h.by_key("app-viewport-tick-640").expect("tick 640").info.rect[0] - track_x3, 320.0);
    assert_eq!(h.by_key("app-viewport-tick-768").expect("tick 768").info.rect[0] - track_x3, 256.0);
    assert_eq!(h.by_key("app-viewport-tick-1024").expect("tick 1024").info.rect[0] - track_x3, 128.0);
}

#[test]
fn left_drag_omits_out_of_range_ticks_instead_of_stacking_at_zero() {
    let h = mount_ruler(RulerState {
        side: AppResizeMode::Left,
        viewport: AppViewport { width: 800, height: 600 },
        scale: 0.5,
        zoom: 1.0,
        breakpoints: vec![640, 1024, 1440],
    });
    // Track width = 400. Breakpoint 640 -> offset 320 -> x = 80.
    // Breakpoints 1024 (offset 512) and 1440 (offset 720) exceed 400 and must be omitted, not clamped to x = 0.
    let track_x = h.by_key("app-viewport-track").expect("track").info.rect[0];
    assert_eq!(h.by_key("app-viewport-tick-640").expect("in-range tick 640").info.rect[0] - track_x, 80.0);
    assert!(h.by_key("app-viewport-tick-1024").is_none(), "out-of-range left-drag tick must be omitted");
    assert!(h.by_key("app-viewport-tick-1440").is_none(), "out-of-range left-drag tick must be omitted");
}

/// ts: a label too close to the previous one is hidden
#[test]
fn label_too_close_to_previous_is_hidden() {
    let h = mount_ruler(RulerState {
        side: AppResizeMode::Right,
        viewport: AppViewport { width: 1280, height: 800 },
        scale: 0.5,
        zoom: 1.0,
        breakpoints: vec![640, 660, 768, 800],
    });
    // 320 px, then 330 (10 from 320: hidden), 384 (64 from 320: shown), 400 (16 from 384: hidden).
    let layout = compute_viewport_ruler(&AppViewportRulerProps {
        side: h.state().side,
        viewport: h.state().viewport,
        scale: h.state().scale,
        zoom: h.state().zoom,
        breakpoints: &h.state().breakpoints,
    });
    assert_eq!(
        layout
            .ticks
            .iter()
            .map(|t| (t.width, if t.labelled { t.width.to_string() } else { String::new() }))
            .collect::<Vec<_>>(),
        vec![(640, "640".to_owned()), (660, String::new()), (768, "768".to_owned()), (800, String::new()),]
    );
    assert!(h.by_key("app-viewport-tick-label-640").is_some());
    assert!(h.by_key("app-viewport-tick-label-660").is_none());
    assert!(h.by_key("app-viewport-tick-label-768").is_some());
    assert!(h.by_key("app-viewport-tick-label-800").is_none());
}

/// ts: a height drag or a corner shows the readout and no ticks
#[test]
fn height_drag_or_corner_shows_readout_and_no_ticks() {
    for side in [AppResizeMode::Top, AppResizeMode::Bottom, AppResizeMode::Corner] {
        let h = mount_ruler(RulerState {
            side,
            viewport: AppViewport { width: 1280, height: 640 },
            scale: 0.5,
            zoom: 1.0,
            breakpoints: vec![640, 768],
        });
        assert_eq!(all_texts(&h).join(""), "1280 × 640");
        assert!(h.by_key("app-viewport-track").is_none());
        assert!(h.by_key("app-viewport-tick-640").is_none());
    }
}
