//! port-of: renderer/components/chat-preferences.test.tsx
//!
//! Desktop e2e for sticky activity headers, real layout/scroll measurement, and
//! `useStickySectionCollapse` scroll + focus restoration.

use std::fs;
use std::path::Path;

use aiden_e2e::{AppHarness, E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID, Options, read_optional_json};
use aiden_feature_settings::SettingsHost;
use aiden_feature_transcript::list::{SCROLL_KEY, TOOLBAR_KEY};
use aiden_feature_transcript::sticky::sticky_header_is_stuck;
use aiden_json::{Value, json};
use aiden_theme::{AppearanceConfig, CollapseTiming, WorkDetails};

const CHAT_ID: &str = "sticky-activity-fixture";
const CHAT_TITLE: &str = "Sticky activity fixture";
const ACTIVITY_SUMMARY: &str = "Explored 36 files";

fn long_timeline(step_count: usize) -> Value {
    let steps: Vec<Value> = (0..step_count)
        .map(|i| {
            json!({
                "kind": "tool",
                "id": format!("tool-{}", i + 1),
                "order": i,
                "toolName": "read_file",
                "toolCallId": format!("call-{}", i + 1),
                "label": "Read file",
                "status": "completed",
                "startedAt": (i + 1) as i64,
                "updatedAt": (i + 2) as i64,
                "finishedAt": (i + 2) as i64,
                "contentOffset": 0,
                "target": format!("src/module_{i}/preferences_and_layout_check.rs"),
            })
        })
        .collect();
    json!({
        "version": 3,
        "generationId": "sticky-run",
        "startedAt": 1,
        "finishedAt": 100,
        "status": "completed",
        "steps": steps,
    })
}

fn seed_sticky_chat(user_data: &Path, workspace_id: Option<&str>, trailing_paragraphs: usize) {
    let chats_dir = user_data.join("chats");
    fs::create_dir_all(&chats_dir).expect("create chats dir");
    let index_path = chats_dir.join("index.json");
    let mut index: Vec<Value> = read_optional_json(&index_path).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let now = 1_767_225_600_000i64;
    let mut meta = json!({
        "providerId": LM_STUDIO_PROVIDER_ID,
        "model": E2E_MODEL_ID,
        "id": CHAT_ID,
        "title": CHAT_TITLE,
        "createdAt": now,
        "updatedAt": now,
    });
    if let (Some(ws), Some(obj)) = (workspace_id, meta.as_object_mut()) {
        obj.insert("workspaceId", Value::from(ws));
    }

    let mut messages = Vec::new();
    // Enough preceding messages so the target section starts well down the scrollport.
    for i in 0..8usize {
        let para = format!("Earlier turn {i}. ").repeat(12);
        messages.push(json!({
            "id": format!("u-pre-{i}"),
            "role": "user",
            "content": format!("Earlier prompt {i}"),
            "createdAt": now + (i * 2) as i64,
        }));
        messages.push(json!({
            "id": format!("a-pre-{i}"),
            "role": "assistant",
            "content": format!("## Earlier reply {i}\n\n{para}"),
            "createdAt": now + (i * 2 + 1) as i64,
        }));
    }

    messages.push(json!({
        "id": "u-target",
        "role": "user",
        "content": "Inspect the codebase and report the findings.",
        "createdAt": now + 100,
    }));

    let trailing: String = (0..trailing_paragraphs)
        .map(|i| {
            format!(
                "### Trailing finding {i}\n\nDetailed prose paragraph {i} that gives the transcript plenty of scrollable content below the activity trail so the reader can scroll past the header without hitting the bottom.\n\n"
            )
        })
        .collect();
    messages.push(json!({
        "id": "a-target",
        "role": "assistant",
        "content": if trailing.is_empty() { "Done.".to_owned() } else { trailing },
        "timeline": long_timeline(36),
        "createdAt": now + 101,
    }));

    let mut full = meta.as_object().cloned().unwrap();
    full.insert("messages", Value::Array(messages));
    fs::write(chats_dir.join(format!("{CHAT_ID}.json")), aiden_json::to_string(&Value::Object(full)))
        .expect("write fixture chat");
    index.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(CHAT_ID));
    index.push(meta);
    fs::write(&index_path, aiden_json::to_string(&Value::Array(index))).expect("write index");
}

fn launch_with_sticky_chat(
    trailing_paragraphs: usize,
    work_details: WorkDetails,
    timing: CollapseTiming,
) -> (AppHarness, String) {
    let app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let mut app = app;
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();
    let workspace_id = app.state().workspaces.first().map(|w| w.id.clone());
    seed_sticky_chat(&user_data, workspace_id.as_deref(), trailing_paragraphs);
    let mut app = app.relaunch();
    app.resize((1280.0, 640.0));
    app.h.update(|s, _| {
        let cfg =
            AppearanceConfig { work_details, work_details_collapse_timing: timing, ..AppearanceConfig::default() };
        s.preview_appearance(&cfg);
        s.save_appearance(&cfg).expect("save appearance");
    });
    app.pump();
    app.click_button(CHAT_TITLE);
    app.wait_until("sticky activity header visible", |a| a.role("button", ACTIVITY_SUMMARY).is_some());
    let header_key = app.role("button", ACTIVITY_SUMMARY).expect("activity header").key().to_owned();
    let feed_key = header_key.strip_suffix("-header").expect("header key ends with -header").to_owned();
    let trail_key = format!("{feed_key}-trail");
    app.wait_until("sticky activity trail open", |a| a.h.by_key(&trail_key).is_some());
    (app, feed_key)
}

fn scroll_offset_y(app: &AppHarness) -> f32 {
    app.state().transcript_ui.scroll_pos.get().map_or(0.0, |p| p.offset[1])
}

fn at_bottom(app: &AppHarness) -> bool {
    app.h.rt.scroll_at_bottom(SCROLL_KEY) == Some(true)
}

fn scroll_to_y(app: &mut AppHarness, y: f32) {
    // Break stick_bottom first via wheel-up if needed, then jump to exact y.
    assert!(app.h.wheel(SCROLL_KEY, 400.0));
    app.h.update(|_, tx| tx.scroll_to_instant(SCROLL_KEY, 0.0, y));
    for _ in 0..4 {
        app.pump();
    }
}

/// Scrolls the reader ~180 pt into the open activity trail (its header stuck below the toolbar,
/// not following the tail) and returns `(reading_top, scroll offset)`.
fn scroll_into_stuck_trail(app: &mut AppHarness, feed_key: &str) -> (f32, f32) {
    let viewport_rect = app.h.by_key(SCROLL_KEY).expect("scroll viewport").info.rect;
    let toolbar_h = app.h.by_key(TOOLBAR_KEY).map_or(0.0, |n| n.info.rect[3]);
    assert!(toolbar_h > 0.0, "desktop chat has a real toolbar height, got {toolbar_h}");
    let reading_top = viewport_rect[1] + toolbar_h;
    let header_key = format!("{feed_key}-header");

    // Scroll so the activity section's top is ~180 pt above reading_top while NOT at the bottom.
    let section_initial = app.h.by_key(feed_key).expect("activity section").info.rect;
    let current_y = scroll_offset_y(app);
    let target_scroll = (current_y + (section_initial[1] - reading_top) + 180.0).max(0.0);
    scroll_to_y(app, target_scroll);

    assert!(!at_bottom(app), "reader is mid-trail, not following the tail");

    let section_before = app.h.by_key(feed_key).expect("section before collapse").info.rect;
    let header_before = app.h.by_key(&header_key).expect("header before collapse");
    assert!(
        sticky_header_is_stuck(section_before[1], header_before.info.rect[1]),
        "header must be stuck: section_top={}, header_top={}",
        section_before[1],
        header_before.info.rect[1]
    );
    assert!(header_before.info.stuck > 1.0, "Rune sticky shift must be active: stuck={:?}", header_before.info.stuck);
    assert!(
        (header_before.info.rect[1] - reading_top).abs() <= 2.0,
        "sticky header rests directly below toolbar: header_top={}, reading_top={reading_top}",
        header_before.info.rect[1]
    );
    (reading_top, target_scroll)
}

/// Folds the completed trail automatically: changing collapse timing from NextInput to Completion
/// clears `retain_latest_work_details`, so Detailed mode folds it (TS `retainDetails` dropping).
fn fold_automatically(app: &mut AppHarness) {
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.work_details_collapse_timing = CollapseTiming::Completion;
        s.preview_appearance(&cfg);
    });
    for _ in 0..4 {
        app.pump();
    }
}

/// A trail at the tail folds without a scroll restore: the follow latch owns the destination.
fn assert_tail_following_fold_does_not_restore() {
    let (mut tail_app, tail_feed_key) = launch_with_sticky_chat(0, WorkDetails::Verbose, CollapseTiming::NextInput);
    tail_app.wait_until("pinned at bottom", at_bottom);
    let tail_header_key = format!("{tail_feed_key}-header");
    let header_at_tail = tail_app.h.by_key(&tail_header_key).expect("header stuck at tail");
    assert!(
        header_at_tail.info.stuck > 1.0,
        "tall bottom activity trail sticks its header even while pinned at bottom"
    );

    tail_app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.work_details = WorkDetails::Compact;
        s.preview_appearance(&cfg);
    });
    for _ in 0..4 {
        tail_app.pump();
    }

    assert!(tail_app.h.by_key(&format!("{tail_feed_key}-trail")).is_none(), "tail trail collapsed");
    assert_eq!(
        tail_app.state().transcript_ui.sticky_sections.get(&tail_feed_key).map(|s| s.restore_count),
        Some(0),
        "tail-following owns the scroll destination"
    );
}

/// ts: automatic trail collapse restores a stuck reader before hiding details, but respects tail following
#[test]
fn sticky_activity_header_auto_collapse_restores_a_stuck_reader_but_respects_tail_following() {
    let (mut app, feed_key) = launch_with_sticky_chat(14, WorkDetails::Detailed, CollapseTiming::NextInput);
    let (reading_top, target_scroll) = scroll_into_stuck_trail(&mut app, &feed_key);

    fold_automatically(&mut app);

    assert!(app.h.by_key(&format!("{feed_key}-trail")).is_none(), "trail collapsed automatically");
    assert_eq!(
        app.state().transcript_ui.sticky_sections.get(&feed_key).map(|s| s.restore_count),
        Some(1),
        "collapse controller restored scroll once"
    );
    let section_after = app.h.by_key(&feed_key).expect("section after collapse").info.rect;
    assert!(
        (section_after[1] - reading_top).abs() <= 4.0,
        "collapsed section scrolled back to reading_top ({reading_top}), got {}",
        section_after[1]
    );
    assert!(
        scroll_offset_y(&app) < target_scroll - 100.0,
        "scroll offset moved back up from {target_scroll} to {}",
        scroll_offset_y(&app)
    );
    drop(app);

    // "but respects tail following": the follow latch owns the new-message destination.
    assert_tail_following_fold_does_not_restore();
}

/// ts: automatically closing a focused activity trail returns focus to its header
#[test]
fn sticky_activity_header_auto_collapse_returns_focus_to_its_header() {
    let (mut app, feed_key) = launch_with_sticky_chat(14, WorkDetails::Detailed, CollapseTiming::NextInput);
    scroll_into_stuck_trail(&mut app, &feed_key);
    let header_key = format!("{feed_key}-header");
    let trail_key = format!("{feed_key}-trail");

    // Focus inside the open trail before automatic collapse.
    app.h.focus(&trail_key);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(trail_key.as_str()));

    fold_automatically(&mut app);

    assert!(app.h.by_key(&trail_key).is_none(), "trail collapsed automatically");
    assert_eq!(app.h.focused().as_deref(), Some(header_key.as_str()), "focus returned to the activity header");
    // AGENTS.md: keyboard focus stays visible. The trail was focused from the keyboard, so the
    // header it hands focus to shows `:focus-visible` (its selection fill), as Chromium does.
    assert!(
        app.h.by_key(&header_key).expect("header after collapse").info.focus_visible,
        "returned keyboard focus shows on the header"
    );
}

#[test]
fn sticky_activity_header_manual_click_restores_scroll() {
    let (mut app, feed_key) = launch_with_sticky_chat(14, WorkDetails::Detailed, CollapseTiming::NextInput);

    let viewport_rect = app.h.by_key(SCROLL_KEY).expect("scroll viewport").info.rect;
    let toolbar_h = app.h.by_key(TOOLBAR_KEY).map_or(0.0, |n| n.info.rect[3]);
    let reading_top = viewport_rect[1] + toolbar_h;

    let header_key = format!("{feed_key}-header");
    let trail_key = format!("{feed_key}-trail");

    let section_initial = app.h.by_key(&feed_key).expect("activity section").info.rect;
    let current_y = scroll_offset_y(&app);
    let target_scroll = (current_y + (section_initial[1] - reading_top) + 200.0).max(0.0);
    scroll_to_y(&mut app, target_scroll);

    let header_before = app.h.by_key(&header_key).expect("stuck header");
    assert!(header_before.info.stuck > 1.0, "header is stuck before manual click");

    assert!(app.h.click(&header_key), "click stuck activity header");
    for _ in 0..4 {
        app.pump();
    }

    assert!(app.h.by_key(&trail_key).is_none(), "manual click collapsed trail");
    assert_eq!(
        app.state().transcript_ui.sticky_sections.get(&feed_key).map(|s| s.restore_count),
        Some(1),
        "manual collapse from a stuck header restores scroll"
    );
    let section_after = app.h.by_key(&feed_key).expect("section after manual collapse").info.rect;
    assert!(
        (section_after[1] - reading_top).abs() <= 4.0,
        "collapsed section sits right below toolbar ({reading_top}), got {}",
        section_after[1]
    );
}

/// ts: automatic folding never scrolls back to an offscreen historical trail
#[test]
fn sticky_activity_auto_collapse_ignores_offscreen_header() {
    let (mut app, feed_key) = launch_with_sticky_chat(24, WorkDetails::Detailed, CollapseTiming::NextInput);
    let viewport_rect = app.h.by_key(SCROLL_KEY).expect("scroll viewport").info.rect;
    let toolbar_h = app.h.by_key(TOOLBAR_KEY).map_or(0.0, |n| n.info.rect[3]);
    let reading_top = viewport_rect[1] + toolbar_h;

    let section_initial = app.h.by_key(&feed_key).expect("activity section").info.rect;
    let current_y = scroll_offset_y(&app);
    // Scroll past the entire activity section (section top + height + 120pt) while still not at bottom.
    let past_section_y = (current_y + (section_initial[1] - reading_top) + section_initial[3] + 120.0).max(0.0);
    scroll_to_y(&mut app, past_section_y);
    assert!(!at_bottom(&app), "still above bottom of long trailing prose");

    let header_key = format!("{feed_key}-header");
    let header_offscreen = app.h.by_key(&header_key).expect("header above viewport").info.rect;
    assert!(
        header_offscreen[1] + header_offscreen[3] <= reading_top,
        "header is offscreen/covered by toolbar: bottom={}, reading_top={reading_top}",
        header_offscreen[1] + header_offscreen[3]
    );

    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.work_details_collapse_timing = CollapseTiming::Completion;
        s.preview_appearance(&cfg);
    });
    for _ in 0..4 {
        app.pump();
    }

    assert!(app.h.by_key(&format!("{feed_key}-trail")).is_none(), "offscreen trail collapsed");
    assert_eq!(
        app.state().transcript_ui.sticky_sections.get(&feed_key).map(|s| s.restore_count),
        Some(0),
        "offscreen/toolbar-covered header must not restore scroll"
    );
}

#[test]
fn sticky_activity_auto_collapse_respects_tail_following() {
    assert_tail_following_fold_does_not_restore();
}

/// ts: automatic folds ignore headers covered by the toolbar but restore visible pinned headers
#[test]
fn sticky_activity_auto_collapse_ignores_header_sliver_under_the_toolbar() {
    let (mut app, feed_key) = launch_with_sticky_chat(24, WorkDetails::Detailed, CollapseTiming::NextInput);
    let viewport_rect = app.h.by_key(SCROLL_KEY).expect("scroll viewport").info.rect;
    let toolbar_h = app.h.by_key(TOOLBAR_KEY).map_or(0.0, |n| n.info.rect[3]);
    assert!(toolbar_h > 16.0, "the toolbar is tall enough to cover a header sliver, got {toolbar_h}");
    let reading_top = viewport_rect[1] + toolbar_h;

    // Scroll until the section's bottom edge (and so its pushed-up sticky header) sits 8 pt
    // under the toolbar: inside the raw viewport, but covered.
    let section_initial = app.h.by_key(&feed_key).expect("activity section").info.rect;
    let current_y = scroll_offset_y(&app);
    let section_bottom = section_initial[1] + section_initial[3];
    scroll_to_y(&mut app, (current_y + section_bottom - (reading_top - 8.0)).max(0.0));
    assert!(!at_bottom(&app), "still above bottom of long trailing prose");

    let header_key = format!("{feed_key}-header");
    let header = app.h.by_key(&header_key).expect("header under the toolbar").info.rect;
    let header_bottom = header[1] + header[3];
    assert!(
        header_bottom > viewport_rect[1] && header_bottom <= reading_top,
        "header sliver is inside the viewport but under the toolbar: bottom={header_bottom}, viewport_top={}, reading_top={reading_top}",
        viewport_rect[1]
    );

    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.work_details_collapse_timing = CollapseTiming::Completion;
        s.preview_appearance(&cfg);
    });
    for _ in 0..4 {
        app.pump();
    }

    assert!(app.h.by_key(&format!("{feed_key}-trail")).is_none(), "covered trail collapsed");
    assert_eq!(
        app.state().transcript_ui.sticky_sections.get(&feed_key).map(|s| s.restore_count),
        Some(0),
        "the toolbar covers the header's sliver inside the raw viewport"
    );
}

fn seed_sticky_thinking_chat(user_data: &Path, workspace_id: Option<&str>) {
    let chats_dir = user_data.join("chats");
    fs::create_dir_all(&chats_dir).expect("create chats dir");
    let index_path = chats_dir.join("index.json");
    let mut index: Vec<Value> = read_optional_json(&index_path).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let now = 1_767_225_600_000i64;
    let chat_id = "sticky-thinking-fixture";
    let chat_title = "Sticky thinking fixture";
    let mut meta = json!({
        "providerId": LM_STUDIO_PROVIDER_ID,
        "model": E2E_MODEL_ID,
        "id": chat_id,
        "title": chat_title,
        "createdAt": now,
        "updatedAt": now,
    });
    if let (Some(ws), Some(obj)) = (workspace_id, meta.as_object_mut()) {
        obj.insert("workspaceId", Value::from(ws));
    }

    let mut messages = Vec::new();
    for i in 0..6usize {
        let para = format!("Earlier turn {i}. ").repeat(12);
        messages.push(json!({
            "id": format!("u-pre-{i}"),
            "role": "user",
            "content": format!("Earlier prompt {i}"),
            "createdAt": now + (i * 2) as i64,
        }));
        messages.push(json!({
            "id": format!("a-pre-{i}"),
            "role": "assistant",
            "content": format!("## Earlier reply {i}\n\n{para}"),
            "createdAt": now + (i * 2 + 1) as i64,
        }));
    }

    messages.push(json!({
        "id": "u-think",
        "role": "user",
        "content": "Think carefully about the layout.",
        "createdAt": now + 100,
    }));

    let reasoning: String = (0..60)
        .map(|i| {
            format!(
                "Step {i}: verifying sticky Thinking header geometry and opaque well surface over scrolled prose.\n"
            )
        })
        .collect();
    let trailing: String = (0..14)
        .map(|i| {
            format!(
                "### Trailing finding {i}\n\nDetailed prose paragraph {i} so the transcript has plenty of scrollable content below the reasoning block.\n\n"
            )
        })
        .collect();
    messages.push(json!({
        "id": "a-think",
        "role": "assistant",
        "content": trailing,
        "reasoning": reasoning,
        "createdAt": now + 101,
    }));

    let mut full = meta.as_object().cloned().unwrap();
    full.insert("messages", Value::Array(messages));
    fs::write(chats_dir.join(format!("{chat_id}.json")), aiden_json::to_string(&Value::Object(full)))
        .expect("write thinking fixture chat");
    index.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(chat_id));
    index.push(meta);
    fs::write(&index_path, aiden_json::to_string(&Value::Array(index))).expect("write index");
}

#[test]
fn sticky_thinking_header_sticks_below_toolbar_and_manual_collapse_restores_scroll() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();
    let workspace_id = app.state().workspaces.first().map(|w| w.id.clone());
    seed_sticky_thinking_chat(&user_data, workspace_id.as_deref());
    let mut app = app.relaunch();
    app.resize((1280.0, 640.0));
    app.pump();
    app.click_button("Sticky thinking fixture");
    app.wait_until("Thinking header visible", |a| a.role("button", "Thought briefly").is_some());

    let header_key = app.role("button", "Thought briefly").expect("Thinking header").key().to_owned();
    let section_key = header_key.strip_suffix("-header").expect("header key ends with -header").to_owned();
    let body_key = format!("{section_key}-body");

    let viewport_rect = app.h.by_key(SCROLL_KEY).expect("scroll viewport").info.rect;
    let toolbar_h = app.h.by_key(TOOLBAR_KEY).map_or(0.0, |n| n.info.rect[3]);
    assert!(toolbar_h > 0.0, "desktop chat has a real toolbar height, got {toolbar_h}");
    let reading_top = viewport_rect[1] + toolbar_h;

    // Bring the Thinking header into view below the toolbar, then click to expand it.
    let section_initial = app.h.by_key(&section_key).expect("Thinking section").info.rect;
    let current_y = scroll_offset_y(&app);
    let show_header_y = (current_y + (section_initial[1] - reading_top) - 24.0).max(0.0);
    scroll_to_y(&mut app, show_header_y);
    assert!(app.h.click(&header_key), "expand Thinking");
    app.wait_until("Thinking body open", |a| a.h.by_key(&body_key).is_some());

    // Scroll mid-way through the expanded reasoning body while not at the bottom.
    let section_open = app.h.by_key(&section_key).expect("Thinking section open").info.rect;
    let open_y = scroll_offset_y(&app);
    let target_scroll = (open_y + (section_open[1] - reading_top) + 220.0).max(0.0);
    scroll_to_y(&mut app, target_scroll);
    assert!(!at_bottom(&app), "reader is mid-reasoning, not following the tail");

    let section_before = app.h.by_key(&section_key).expect("section before collapse").info.rect;
    let header_before = app.h.by_key(&header_key).expect("header before collapse");
    assert!(
        sticky_header_is_stuck(section_before[1], header_before.info.rect[1]),
        "Thinking header must be stuck: section_top={}, header_top={}",
        section_before[1],
        header_before.info.rect[1]
    );
    assert!(header_before.info.stuck > 1.0, "Rune sticky shift must be active: stuck={:?}", header_before.info.stuck);
    assert!(
        (header_before.info.rect[1] - reading_top).abs() <= 2.0,
        "sticky Thinking header rests directly below toolbar: header_top={}, reading_top={reading_top}",
        header_before.info.rect[1]
    );

    // Keyboard focus on the Thinking header stays visible (`:focus-visible` fill).
    app.h.focus(&header_key);
    app.pump();
    assert!(
        app.h.by_key(&header_key).expect("focused Thinking header").info.focus_visible,
        "keyboard focus stays visible on the sticky Thinking header"
    );

    // Manual collapse from the stuck Thinking header restores scroll to reading_top right away,
    // and unmounts the body once the 320 ms fold transition lands.
    assert!(app.h.click(&header_key), "collapse stuck Thinking header");
    for _ in 0..4 {
        app.pump();
    }
    assert_eq!(
        app.state().transcript_ui.sticky_sections.get(&section_key).map(|s| s.restore_count),
        Some(1),
        "manual collapse from a stuck Thinking header restores scroll once"
    );
    let section_after = app.h.by_key(&section_key).expect("section after collapse").info.rect;
    assert!(
        (section_after[1] - reading_top).abs() <= 4.0,
        "collapsed Thinking section sits right below toolbar ({reading_top}), got {}",
        section_after[1]
    );
    assert!(
        scroll_offset_y(&app) < target_scroll - 100.0,
        "scroll offset moved back up from {target_scroll} to {}",
        scroll_offset_y(&app)
    );
    app.advance_clock(400);
    for _ in 0..4 {
        app.pump();
    }
    assert!(app.h.by_key(&body_key).is_none(), "Thinking body collapsed after fold");
}

/// Folding the last trail from its stuck header, then opening it again, lands at the chat's end
/// at once and leaves it following: the next reply still scrolls into view.
#[test]
fn toggling_the_tail_trail_keeps_the_chat_following() {
    let (mut app, feed_key) = launch_with_sticky_chat(0, WorkDetails::Verbose, CollapseTiming::NextInput);
    app.wait_until("pinned at bottom", at_bottom);
    for open in [false, true] {
        app.click_button(ACTIVITY_SUMMARY);
        assert_eq!(app.h.by_key(&format!("{feed_key}-trail")).is_some(), open, "the header toggles its trail");
        assert!(at_bottom(&app), "open={open}: the view is at the end in the frame the row changes");
        assert_eq!(app.h.rt.scroll_pinned(SCROLL_KEY), Some(true), "open={open}: the view still follows its end");
    }
}

/// rust-only: the harness's window takes its new size at once, also when something else changes the app
/// in the same frame (Rune would ease to it), and when the window gets too narrow for the sidebar.
#[test]
fn a_new_window_size_is_there_at_once_whatever_else_changes() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();
    let workspace_id = app.state().workspaces.first().map(|w| w.id.clone());
    seed_sticky_chat(&user_data, workspace_id.as_deref(), 24);
    let mut app = app.relaunch();
    let places = |app: &AppHarness| -> std::collections::BTreeMap<String, [f32; 4]> {
        // The message box's row of buttons follows its own width a moment later.
        let of_chat = |path: &str| path.contains("/conversation/transcript") && !path.contains("/composer-footer");
        let all = app.h.elements().into_iter().filter(|e| of_chat(&e.path) && !e.exiting);
        all.map(|e| (e.path, e.rect)).collect()
    };
    for _ in 0..30 {
        app.pump();
    }
    for (size, busy) in [
        ((1280.0, 640.0), false),
        ((1280.0, 800.0), true),
        ((1280.0, 640.0), true),
        ((600.0, 640.0), false),
        ((1280.0, 640.0), true),
        ((600.0, 640.0), true),
    ] {
        if busy {
            app.h.rt.update(|s: &mut aiden_desktop::app::App, _| s.sync());
        }
        app.resize(size);
        let at_once = places(&app);
        for _ in 0..30 {
            app.pump();
        }
        let later = places(&app);
        let moved: Vec<_> = at_once
            .iter()
            .filter_map(|(path, was)| later.get(path).map(|is| (path, was, is)))
            .filter(|(_, was, is)| was.iter().zip(*is).any(|(a, b)| (a - b).abs() > 1.0))
            .collect();
        assert!(!at_once.is_empty(), "the chat is open");
        assert!(moved.is_empty(), "{size:?}, something else changed: {busy}: {moved:#?}");
    }
}
