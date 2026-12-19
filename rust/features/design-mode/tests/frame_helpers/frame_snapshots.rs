//! port-of: renderer/design/frame-snapshots.test.ts

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::app_frame::AppViewport;
use aiden_feature_design_mode::frame_helpers::frame_snapshots::{
    ComponentSnapshotKeyInput, ComponentSnapshotStableKeyInput, DESIGN_SNAPSHOT_LIMIT, FrameCaptureOutcome,
    FrameSnapshotCache, FrameSnapshotKey, FrameSnapshotLatest, FrameSnapshotPeek, FrameSnapshotSource, SnapshotRect,
    SnapshotScheme, begin_frame_snapshot_capture, component_snapshot_key, component_snapshot_stable_key,
    finish_frame_snapshot_capture, resolve_component_frame_snapshot, stable_key_from_component_snapshot_key,
};

/// ts: the cache keeps the 60 most recently used snapshots
#[test]
fn cache_keeps_60_most_recently_used_snapshots() {
    let mut cache = FrameSnapshotCache::default();
    for index in 0..DESIGN_SNAPSHOT_LIMIT {
        cache.set(&format!("f{index}"), 0.into(), format!("data:{index}"), None, FrameSnapshotSource::Screen);
    }
    // Reading f0 makes it MRU, so f1 is LRU.
    assert_eq!(cache.get("f0", &0.into()).as_deref(), Some("data:0"));
    cache.set("extra", 0.into(), "data:extra", None, FrameSnapshotSource::Screen);
    assert_eq!(cache.get("f1", &0.into()), None, "the least recently used snapshot is dropped");
    assert_eq!(cache.get("f0", &0.into()).as_deref(), Some("data:0"));
    assert_eq!(cache.get("extra", &0.into()).as_deref(), Some("data:extra"));
    assert_eq!(
        cache.get(&format!("f{}", DESIGN_SNAPSHOT_LIMIT - 1), &0.into()).as_deref(),
        Some(format!("data:{}", DESIGN_SNAPSHOT_LIMIT - 1).as_str())
    );
}

/// ts: a snapshot belongs to one version of the frame's file
#[test]
fn snapshot_belongs_to_one_file_version() {
    let mut cache = FrameSnapshotCache::default();
    cache.set("page", 3.into(), "data:old", None, FrameSnapshotSource::Screen);
    assert_eq!(cache.get("page", &3.into()).as_deref(), Some("data:old"));
    assert_eq!(cache.get("page", &4.into()), None, "a newer file version invalidates it");
    cache.set("page", 4.into(), "data:new", None, FrameSnapshotSource::Screen);
    assert_eq!(cache.get("page", &4.into()).as_deref(), Some("data:new"));
    assert_eq!(cache.get("page", &3.into()), None, "and the old version's picture is gone");
}

/// ts: subscribers hear about new snapshots
#[test]
fn subscribers_hear_about_new_snapshots() {
    let mut cache = FrameSnapshotCache::default();
    let heard = Rc::new(Cell::new(0usize));
    let heard_cb = Rc::clone(&heard);
    let stop = cache.subscribe(move || heard_cb.set(heard_cb.get() + 1));
    cache.set("a", 0.into(), "data:a", None, FrameSnapshotSource::Screen);
    cache.unsubscribe(stop);
    cache.set("b", 0.into(), "data:b", None, FrameSnapshotSource::Screen);
    assert_eq!(heard.get(), 1);
}

/// ts: capturing asks main for the frame's rectangle and stores the picture
#[test]
fn capturing_asks_main_for_rect_and_stores_picture() {
    let mut cache = FrameSnapshotCache::default();
    let rect = SnapshotRect { x: 10.4, y: 20.0, width: 300.0, height: 200.0 };
    let pending = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    assert_eq!(pending.rect, rect);

    let url = finish_frame_snapshot_capture(
        &mut cache,
        pending,
        FrameCaptureOutcome::DataUrl("data:image/png;base64,AAAA".to_owned()),
    );
    assert_eq!(url.as_deref(), Some("data:image/png;base64,AAAA"));
    assert_eq!(cache.get("page", &2.into()), url);
}

/// ts: a failed capture keeps the snapshot the frame already had
#[test]
fn failed_capture_keeps_existing_snapshot() {
    let mut cache = FrameSnapshotCache::default();
    cache.set("page", 2.into(), "data:kept", None, FrameSnapshotSource::Screen);
    let rect = SnapshotRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 };

    let p1 = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    assert_eq!(
        finish_frame_snapshot_capture(&mut cache, p1, FrameCaptureOutcome::Error("unavailable".to_owned())),
        None
    );

    let p2 = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    assert_eq!(
        finish_frame_snapshot_capture(&mut cache, p2, FrameCaptureOutcome::Error("window closed".to_owned())),
        None
    );
    assert_eq!(cache.get("page", &2.into()).as_deref(), Some("data:kept"));
}

/// ts: a capture still on its way when the frame's picture is forgotten is not kept
#[test]
fn capture_in_flight_when_forgotten_is_discarded() {
    let mut cache = FrameSnapshotCache::default();
    let rect = SnapshotRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 };
    let pending = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    cache.forget("page");
    let res = finish_frame_snapshot_capture(
        &mut cache,
        pending,
        FrameCaptureOutcome::DataUrl("data:before-the-edit".to_owned()),
    );
    assert_eq!(res, None);
    assert_eq!(cache.get("page", &2.into()), None, "the picture from before the edit is not kept");

    let after = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    let ok = finish_frame_snapshot_capture(
        &mut cache,
        after,
        FrameCaptureOutcome::DataUrl("data:after-the-edit".to_owned()),
    );
    assert_eq!(ok.as_deref(), Some("data:after-the-edit"));
    assert_eq!(cache.get("page", &2.into()).as_deref(), Some("data:after-the-edit"));
}

/// ts: a capture that ends after a later picture was kept leaves that picture in place
#[test]
fn capture_ending_after_later_picture_leaves_later_in_place() {
    let mut cache = FrameSnapshotCache::default();
    let rect = SnapshotRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 };
    let pending = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    cache.set("page", 3.into(), "data:newer", None, FrameSnapshotSource::Screen);
    let res = finish_frame_snapshot_capture(&mut cache, pending, FrameCaptureOutcome::DataUrl("data:older".to_owned()));
    assert_eq!(res, None);
    assert_eq!(cache.get("page", &3.into()).as_deref(), Some("data:newer"));
}

/// ts: of two captures on their way at once, the picture from the one that started last is kept
#[test]
fn concurrent_captures_keep_the_one_that_started_last() {
    let rect = SnapshotRect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 };

    // Earlier completes first, later still replaces it.
    let mut cache = FrameSnapshotCache::default();
    let first = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    let second = begin_frame_snapshot_capture(&mut cache, "page", 2.into(), rect);
    assert_eq!(
        finish_frame_snapshot_capture(&mut cache, first, FrameCaptureOutcome::DataUrl("data:first".to_owned()))
            .as_deref(),
        Some("data:first")
    );
    assert_eq!(
        finish_frame_snapshot_capture(&mut cache, second, FrameCaptureOutcome::DataUrl("data:second".to_owned()))
            .as_deref(),
        Some("data:second")
    );
    assert_eq!(cache.get("page", &2.into()).as_deref(), Some("data:second"));

    // Later completes first, earlier is dropped.
    let mut other = FrameSnapshotCache::default();
    let earlier = begin_frame_snapshot_capture(&mut other, "page", 2.into(), rect);
    let later = begin_frame_snapshot_capture(&mut other, "page", 2.into(), rect);
    assert_eq!(
        finish_frame_snapshot_capture(&mut other, later, FrameCaptureOutcome::DataUrl("data:later".to_owned()))
            .as_deref(),
        Some("data:later")
    );
    assert_eq!(
        finish_frame_snapshot_capture(&mut other, earlier, FrameCaptureOutcome::DataUrl("data:earlier".to_owned())),
        None
    );
    assert_eq!(other.get("page", &2.into()).as_deref(), Some("data:later"));
}

/// ts: 6c: componentSnapshotKey distinguishes every visual input dimension
#[test]
fn component_snapshot_key_distinguishes_every_visual_dimension() {
    let base = ComponentSnapshotKeyInput {
        board_run_key: "http://127.0.0.1:5174#10",
        save_gen: 0,
        viewport: AppViewport { width: 480, height: 200 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    };
    let keys = [
        component_snapshot_key(&base),
        component_snapshot_key(&ComponentSnapshotKeyInput { board_run_key: "http://127.0.0.1:5174#11", ..base }),
        component_snapshot_key(&ComponentSnapshotKeyInput { save_gen: 1, ..base }),
        component_snapshot_key(&ComponentSnapshotKeyInput {
            viewport: AppViewport { width: 481, height: 200 },
            ..base
        }),
        component_snapshot_key(&ComponentSnapshotKeyInput {
            viewport: AppViewport { width: 480, height: 201 },
            ..base
        }),
        component_snapshot_key(&ComponentSnapshotKeyInput { app_scheme: SnapshotScheme::Dark, ..base }),
        component_snapshot_key(&ComponentSnapshotKeyInput { dark: true, ..base }),
    ];
    let unique: HashSet<&String> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len());
}

/// ts: 6c: peek returns dataUrl and source without mutating LRU order while get promotes MRU
#[test]
fn peek_does_not_touch_lru_while_get_promotes_mru() {
    let mut cache = FrameSnapshotCache::new(2, 24 * 1024 * 1024);
    cache.set("a", "k1".into(), "data:a", None, FrameSnapshotSource::Screen);
    cache.set("b", "k1".into(), "data:b", None, FrameSnapshotSource::Offscreen);

    assert_eq!(
        cache.peek("a", &"k1".into()),
        Some(FrameSnapshotPeek { data_url: "data:a".to_owned(), source: FrameSnapshotSource::Screen })
    );
    assert_eq!(
        cache.peek("b", &"k1".into()),
        Some(FrameSnapshotPeek { data_url: "data:b".to_owned(), source: FrameSnapshotSource::Offscreen })
    );
    assert_eq!(cache.peek("a", &"k2".into()), None);

    cache.set("c", "k1".into(), "data:c", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek("a", &"k1".into()), None, "peek must not promote 'a' in LRU");
    assert_eq!(
        cache.peek("b", &"k1".into()),
        Some(FrameSnapshotPeek { data_url: "data:b".to_owned(), source: FrameSnapshotSource::Offscreen })
    );

    assert_eq!(cache.get("b", &"k1".into()).as_deref(), Some("data:b"));
    cache.set("d", "k1".into(), "data:d", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek("c", &"k1".into()), None);
    assert_eq!(
        cache.peek("b", &"k1".into()),
        Some(FrameSnapshotPeek { data_url: "data:b".to_owned(), source: FrameSnapshotSource::Offscreen })
    );
}

/// ts: 6c: byte-budget LRU evicts oldest entries under count limit and forget reclaims bytes
#[test]
fn byte_budget_lru_evicts_oldest_and_forget_reclaims_bytes() {
    let mut cache = FrameSnapshotCache::new(60, 25);
    cache.set("a", "k".into(), "0123456789", None, FrameSnapshotSource::Offscreen);
    cache.set("b", "k".into(), "0123456789", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.byte_size(), 20);

    assert_eq!(cache.get("a", &"k".into()).as_deref(), Some("0123456789"));
    cache.set("c", "k".into(), "abcdefghij", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek("b", &"k".into()), None);
    assert_eq!(cache.peek("a", &"k".into()).map(|p| p.data_url).as_deref(), Some("0123456789"));
    assert_eq!(cache.peek("c", &"k".into()).map(|p| p.data_url).as_deref(), Some("abcdefghij"));
    assert_eq!(cache.byte_size(), 20);

    cache.set("a", "k2".into(), "1234", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.byte_size(), 14);
    cache.forget("c");
    assert_eq!(cache.byte_size(), 4);

    // Single entry larger than cap stays (`entries.len() > 1` guard).
    cache.set("huge", "k".into(), "x".repeat(40), None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek("a", &"k2".into()), None);
    assert_eq!(cache.peek("huge", &"k".into()).map(|p| p.data_url.len()), Some(40));
    assert_eq!(cache.byte_size(), 40);
}

/// ts: 6c (UI m2): peekLatest returns latest entry without touching LRU and stableKey ignores saveGen only
#[test]
fn peek_latest_does_not_touch_lru_and_stable_key_ignores_save_gen() {
    let stable_input = ComponentSnapshotStableKeyInput {
        board_run_key: "http://127.0.0.1:5174#10",
        viewport: AppViewport { width: 480, height: 200 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    };
    let k0 = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: stable_input.board_run_key,
        save_gen: 0,
        viewport: stable_input.viewport,
        app_scheme: stable_input.app_scheme,
        dark: stable_input.dark,
    });
    let k1 = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: stable_input.board_run_key,
        save_gen: 1,
        viewport: stable_input.viewport,
        app_scheme: stable_input.app_scheme,
        dark: stable_input.dark,
    });
    let k_dark = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: stable_input.board_run_key,
        save_gen: 0,
        viewport: stable_input.viewport,
        app_scheme: stable_input.app_scheme,
        dark: true,
    });
    let stable = component_snapshot_stable_key(&stable_input);

    assert_eq!(
        stable_key_from_component_snapshot_key(&FrameSnapshotKey::String(k0.clone())).as_deref(),
        Some(stable.as_str())
    );
    assert_eq!(stable_key_from_component_snapshot_key(&FrameSnapshotKey::String(k1)).as_deref(), Some(stable.as_str()));
    assert_ne!(
        stable_key_from_component_snapshot_key(&FrameSnapshotKey::String(k_dark)).as_deref(),
        Some(stable.as_str())
    );
    assert_eq!(stable_key_from_component_snapshot_key(&FrameSnapshotKey::Number(42)), None);

    let mut cache = FrameSnapshotCache::new(2, 24 * 1024 * 1024);
    cache.set("a", FrameSnapshotKey::String(k0.clone()), "data:a0", None, FrameSnapshotSource::Offscreen);
    cache.set("b", FrameSnapshotKey::String(k0.clone()), "data:b0", None, FrameSnapshotSource::Offscreen);
    assert_eq!(
        cache.peek_latest("a"),
        Some(FrameSnapshotLatest {
            version: FrameSnapshotKey::String(k0.clone()),
            data_url: "data:a0".to_owned(),
            source: FrameSnapshotSource::Offscreen,
        })
    );
    cache.set("c", FrameSnapshotKey::String(k0), "data:c0", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek_latest("a"), None);
}

#[test]
fn resolve_component_snapshot_treats_empty_key_as_none_and_budget_uses_utf16() {
    let mut cache = FrameSnapshotCache::new(60, 10);
    cache.set("f1", FrameSnapshotKey::String(String::new()), "data:empty", None, FrameSnapshotSource::Offscreen);
    assert_eq!(resolve_component_frame_snapshot(&cache, "f1", Some(""), None, false), None);

    // 4-byte UTF-8 emoji is 2 UTF-16 code units, matching JS string.length.
    let mut utf16_cache = FrameSnapshotCache::new(60, 10);
    utf16_cache.set("e1", 0.into(), "😀😀😀😀😀", None, FrameSnapshotSource::Screen);
    assert_eq!(utf16_cache.byte_size(), 10);
}
