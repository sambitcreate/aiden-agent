//! port-of: renderer/shared/design-canvas/ready-for-dev.test.ts

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::pages::duplicate_page;
use aiden_design_core::placement::{CopyFramesOptions, copy_frames};
use aiden_design_core::ready_for_dev::{
    DesignReadyForDev, DesignReadyForDevLimits, ReadyForDevContext, ReadyForDevStaleReason, ReadyForDevStatus,
    can_mark_ready_for_dev, create_ready_for_dev, parse_iso_timestamp_ms, parse_ready_for_dev,
    ready_for_dev_fingerprint, ready_for_dev_stale_summary, ready_for_dev_status,
};
use aiden_design_core::schema::{DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_design_core::tweaks::DesignTweakValues;
use aiden_json::{Value, json};
use regex::Regex;

fn app_frame() -> DesignFrame {
    let mut f = DesignFrame::new("app-1", DesignFrameKind::App, "Pricing", "page-1");
    f.x = 100.0;
    f.y = 200.0;
    f.w = 640.0;
    f.h = 436.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some("web".into());
    f.route = Some("/pricing".into());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.color_scheme = Some(DesignColorScheme::Light);
    f
}

fn component_frame() -> DesignFrame {
    let mut f = DesignFrame::new("comp-1", DesignFrameKind::Component, "Primary", "page-1");
    f.w = 400.0;
    f.h = 276.0;
    f.app_root = Some(".".into());
    f.component_file = Some("src/Button.canvas.tsx".into());
    f.export_name = Some("Primary".into());
    f.viewport = Some(AppViewport { width: 400, height: 240 });
    f.scale = Some(1.0);
    f
}

fn file_frame() -> DesignFrame {
    let mut f = DesignFrame::new("file-1", DesignFrameKind::File, "Landing", "page-1");
    f.w = 640.0;
    f.h = 480.0;
    f.path = Some("design/landing.html".into());
    f.design_width = Some(1280);
    let mut tweaks = DesignTweakValues::new();
    tweaks.insert("accent".into(), "blue".into());
    tweaks.insert("density".into(), "compact".into());
    f.tweaks = Some(tweaks);
    f
}

/// ts: canMarkReadyForDev allows only app, component, and file frames
#[test]
fn can_mark_ready_for_dev_allows_only_app_component_and_file_frames() {
    assert!(can_mark_ready_for_dev(DesignFrameKind::App));
    assert!(can_mark_ready_for_dev(DesignFrameKind::Component));
    assert!(can_mark_ready_for_dev(DesignFrameKind::File));
    for kind in [
        DesignFrameKind::Note,
        DesignFrameKind::Shape,
        DesignFrameKind::Group,
        DesignFrameKind::Styles,
        DesignFrameKind::Artifact,
        DesignFrameKind::Image,
        DesignFrameKind::Connector,
        DesignFrameKind::Stroke,
        DesignFrameKind::Text,
        DesignFrameKind::Frame,
    ] {
        assert!(!can_mark_ready_for_dev(kind), "{kind:?}");
    }
}

/// ts: readyForDevFingerprint ignores canvas position, scale, and title, but tracks rendered settings
#[test]
fn ready_for_dev_fingerprint_ignores_position_scale_title_and_tracks_rendered_settings() {
    let base = app_frame();
    let mut moved = base.clone();
    moved.x = 999.0;
    moved.y = -400.0;
    moved.w = 320.0;
    moved.h = 236.0;
    moved.scale = Some(0.25);
    moved.title = "Renamed".into();
    moved.label = Some("v2".into());
    assert_eq!(ready_for_dev_fingerprint(&base), ready_for_dev_fingerprint(&moved));

    let mut diff_route = base.clone();
    diff_route.route = Some("/billing".into());
    assert_ne!(ready_for_dev_fingerprint(&base), ready_for_dev_fingerprint(&diff_route));

    let mut diff_vp = base.clone();
    diff_vp.viewport = Some(AppViewport { width: 390, height: 844 });
    assert_ne!(ready_for_dev_fingerprint(&base), ready_for_dev_fingerprint(&diff_vp));

    let mut diff_scheme = base.clone();
    diff_scheme.color_scheme = Some(DesignColorScheme::Dark);
    assert_ne!(ready_for_dev_fingerprint(&base), ready_for_dev_fingerprint(&diff_scheme));

    let mut diff_root = base.clone();
    diff_root.app_root = Some("admin".into());
    assert_ne!(ready_for_dev_fingerprint(&base), ready_for_dev_fingerprint(&diff_root));

    let comp = component_frame();
    let mut c2 = comp.clone();
    c2.export_name = Some("Secondary".into());
    assert_ne!(ready_for_dev_fingerprint(&comp), ready_for_dev_fingerprint(&c2));
    let mut c3 = comp.clone();
    c3.component_file = Some("src/Other.canvas.tsx".into());
    assert_ne!(ready_for_dev_fingerprint(&comp), ready_for_dev_fingerprint(&c3));
    let mut c4 = comp.clone();
    c4.color_scheme = Some(DesignColorScheme::Dark);
    assert_ne!(ready_for_dev_fingerprint(&comp), ready_for_dev_fingerprint(&c4));

    let file = file_frame();
    let mut reordered = file.clone();
    let mut tw = DesignTweakValues::new();
    tw.insert("density".into(), "compact".into());
    tw.insert("accent".into(), "blue".into());
    reordered.tweaks = Some(tw);
    assert_eq!(ready_for_dev_fingerprint(&file), ready_for_dev_fingerprint(&reordered));

    let mut f_dw = file.clone();
    f_dw.design_width = Some(390);
    assert_ne!(ready_for_dev_fingerprint(&file), ready_for_dev_fingerprint(&f_dw));

    let mut f_dark = file.clone();
    f_dark.dark = Some(true);
    assert_ne!(ready_for_dev_fingerprint(&file), ready_for_dev_fingerprint(&f_dark));

    let mut f_tw = file.clone();
    let mut tw2 = DesignTweakValues::new();
    tw2.insert("accent".into(), "red".into());
    tw2.insert("density".into(), "compact".into());
    f_tw.tweaks = Some(tw2);
    assert_ne!(ready_for_dev_fingerprint(&file), ready_for_dev_fingerprint(&f_tw));
}

/// ts: parseReadyForDev validates fields and drops malformed payloads
#[test]
fn parse_ready_for_dev_validates_fields_and_drops_malformed_payloads() {
    let valid = parse_ready_for_dev(Some(&json!({
        "markedAt": "2026-12-04T12:00:00.000Z",
        "markedBy": "person",
        "fingerprint": "app|.|/|1280x800|light"
    })));
    assert_eq!(
        valid,
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Person,
            fingerprint: Some("app|.|/|1280x800|light".into()),
        })
    );
    assert_eq!(
        parse_ready_for_dev(Some(&json!({"markedAt": "2026-12-04T12:00:00.000Z", "markedBy": "aiden"}))),
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Aiden,
            fingerprint: None,
        })
    );
    let long_fp = "x".repeat(DesignReadyForDevLimits::FINGERPRINT_CHARS + 50);
    assert_eq!(
        parse_ready_for_dev(Some(&json!({
            "markedAt": "2026-12-04T12:00:00.000Z",
            "markedBy": "person",
            "fingerprint": long_fp
        })))
        .and_then(|r| r.fingerprint)
        .map(|s| s.len()),
        Some(DesignReadyForDevLimits::FINGERPRINT_CHARS)
    );
    assert_eq!(
        parse_ready_for_dev(Some(&json!({
            "markedAt": "2026-12-04T12:00:00.000Z",
            "markedBy": "person",
            "fingerprint": "bad\nline"
        }))),
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Person,
            fingerprint: None,
        })
    );
    assert_eq!(
        parse_ready_for_dev(Some(&json!({
            "markedAt": "2026-12-04T12:00:00.000Z",
            "markedBy": "person",
            "fingerprint": 42
        }))),
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Person,
            fingerprint: None,
        })
    );
    for bad in [
        Value::Null,
        json!("ready"),
        json!({}),
        json!({"markedAt": "not-a-date", "markedBy": "person"}),
        json!({"markedAt": "2026-12-04T12:00:00.000Z", "markedBy": "bot"}),
    ] {
        assert_eq!(parse_ready_for_dev(Some(&bad)), None, "{bad:?}");
    }
}

/// ts: hashed fingerprint detects tweak changes past 512 chars and survives newlines/tabs in tweak values
#[test]
fn hashed_fingerprint_detects_tweak_changes_past_512_chars_and_survives_newlines_tabs() {
    let mut many_tweaks = DesignTweakValues::new();
    for index in 0..12 {
        many_tweaks.insert(format!("field{index:02}"), format!("{}\nline\t{index}", "a".repeat(80)));
    }
    let mut base = file_frame();
    base.tweaks = Some(many_tweaks.clone());
    let stamp = create_ready_for_dev(&base, DesignAuthor::Person, "2026-12-04T12:00:00.000Z");
    assert!(Regex::new(r"^v1:[0-9a-f]{32}$").unwrap().is_match(stamp.fingerprint.as_deref().unwrap_or("")));

    let reparsed = parse_ready_for_dev(Some(&aiden_json::to_value(&stamp).unwrap()));
    assert_eq!(reparsed, Some(stamp));

    let mut stamped = file_frame();
    stamped.tweaks = Some(many_tweaks.clone());
    stamped.ready_for_dev = reparsed.clone();
    assert!(matches!(ready_for_dev_status(&stamped, ReadyForDevContext::default()), ReadyForDevStatus::Ready { .. }));

    let mut mutated_tweaks = many_tweaks;
    mutated_tweaks.insert("field11".into(), format!("{}\nline\tCHANGED", "a".repeat(80)));
    let mut mutated = file_frame();
    mutated.tweaks = Some(mutated_tweaks);
    mutated.ready_for_dev = reparsed;
    let status = ready_for_dev_status(&mutated, ReadyForDevContext::default());
    assert_eq!(
        status,
        ReadyForDevStatus::Stale {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Person,
            reasons: vec![ReadyForDevStaleReason::ConfigChanged],
        }
    );
}

/// ts: copyFrames and duplicatePage strip readyForDev from unreviewed copies while preserving originals
#[test]
fn copy_frames_and_duplicate_page_strip_ready_for_dev_while_preserving_originals() {
    let base = app_frame();
    let mut ready = app_frame();
    ready.ready_for_dev = Some(create_ready_for_dev(&base, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));
    let mut doc = empty_design_canvas();
    doc.frames = vec![ready.clone()];

    let mut next = 0usize;
    let copied = copy_frames(
        &doc,
        &[ready.id.as_str()],
        || {
            next += 1;
            format!("copy-{next}")
        },
        CopyFramesOptions { dx: 40.0, dy: 40.0, created_by: DesignAuthor::Person, keep_group_lock: false },
    )
    .unwrap();
    let copy_id = copied.copies.get(&ready.id).unwrap();
    assert!(copied.doc.frames.iter().find(|f| f.id == ready.id).unwrap().ready_for_dev.is_some());
    assert!(copied.doc.frames.iter().find(|f| f.id == *copy_id).unwrap().ready_for_dev.is_none());

    let duped_page = duplicate_page(&doc, "page-1", "page-2", || {
        next += 1;
        format!("page-copy-{next}")
    });
    assert!(duped_page.frames.iter().find(|f| f.page_id == "page-1").unwrap().ready_for_dev.is_some());
    assert!(duped_page.frames.iter().find(|f| f.page_id == "page-2").unwrap().ready_for_dev.is_none());
}

/// ts: readyForDevStatus detects clean ready, config-changed, code-saved, and open-comments staleness
#[test]
fn ready_for_dev_status_detects_clean_ready_and_all_stale_reasons() {
    let unmarked = app_frame();
    assert_eq!(ready_for_dev_status(&unmarked, ReadyForDevContext::default()), ReadyForDevStatus::None);

    let approved_iso = "2026-12-04T12:00:00.000Z";
    let approved_ms = parse_iso_timestamp_ms(approved_iso).unwrap();
    let mut stamped = app_frame();
    stamped.ready_for_dev = Some(create_ready_for_dev(&unmarked, DesignAuthor::Person, approved_iso));
    assert_eq!(
        ready_for_dev_status(
            &stamped,
            ReadyForDevContext { last_saved_at_ms: Some(approved_ms - 1000.0), open_comments: 0 }
        ),
        ReadyForDevStatus::Ready { marked_at: approved_iso.into(), marked_by: DesignAuthor::Person }
    );

    let mut moved = stamped.clone();
    moved.x = 500.0;
    moved.y = 500.0;
    moved.title = "Still Ready".into();
    assert!(matches!(ready_for_dev_status(&moved, ReadyForDevContext::default()), ReadyForDevStatus::Ready { .. }));

    let mut resized = stamped.clone();
    resized.viewport = Some(AppViewport { width: 390, height: 844 });
    let stale_all = ready_for_dev_status(
        &resized,
        ReadyForDevContext { last_saved_at_ms: Some(approved_ms + 5000.0), open_comments: 2 },
    );
    let expected_reasons = vec![
        ReadyForDevStaleReason::ConfigChanged,
        ReadyForDevStaleReason::CodeSaved,
        ReadyForDevStaleReason::OpenComments,
    ];
    assert_eq!(
        stale_all,
        ReadyForDevStatus::Stale {
            marked_at: approved_iso.into(),
            marked_by: DesignAuthor::Person,
            reasons: expected_reasons.clone(),
        }
    );
    assert_eq!(
        ready_for_dev_stale_summary(&expected_reasons, 2),
        "code updated since approval, frame settings changed, 2 unresolved comments"
    );
    assert_eq!(ready_for_dev_stale_summary(&[ReadyForDevStaleReason::OpenComments], 1), "1 unresolved comment");
}

// rust-only: rollover dates and colonless timezone offsets match V8 Date.parse
#[test]
fn parse_iso_timestamp_matches_v8_rollover_and_tz_offsets() {
    assert_eq!(parse_iso_timestamp_ms("2026-02-31T00:00:00Z"), Some(1_772_496_000_000.0));
    assert_eq!(parse_iso_timestamp_ms("2026-04-31T00:00:00Z"), Some(1_777_593_600_000.0));
    assert_eq!(parse_iso_timestamp_ms("2026-02-32T00:00:00Z"), None);
    assert_eq!(parse_iso_timestamp_ms("2026-01-01T00:00:00+0200"), Some(1_767_218_400_000.0));
}
