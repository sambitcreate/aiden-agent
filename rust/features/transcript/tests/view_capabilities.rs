//! Feature-level Rune Harness tests for WORK 2–5:
//! - live tool-step rows via `TranscriptSource::live_timeline` and follow-bottom while streaming
//! - external Markdown image consent gating via defaulted `TranscriptHost` methods
//! - compaction rows from live and saved timelines
//! - long prompt wrapping, folding, full copy, pointer selection, and older-content reachability
//!   under reduced motion.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly")]

use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_feature_transcript::link_open::LINK_CONTEXT_MENU_KEY;
use aiden_feature_transcript::list::{SCROLL_KEY, STACK_KEY, TRANSCRIPT_KEY, column_gutter};
use aiden_feature_transcript::{
    TranscriptActions, TranscriptChrome, TranscriptClock, TranscriptHost, TranscriptSnapshot, TranscriptSource,
    TranscriptUi, sync, view, view_with_chrome,
};
use aiden_markdown::ImageView;
use aiden_protocol::{ChatMessage, GenerationTimeline};
use aiden_rune_test::Harness;
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_transcript_core::activity::{ActivityMark, AgentActivity, AgentActivityPhase};
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;
use rune::{Cx, El, Tx};
use serde_json::{Value, json};

fn host_view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    view(s, cx)
}

fn mount_sized(mut host: FakeHost, size: (f32, f32)) -> Harness<FakeHost> {
    sync(&mut host);
    let dark = host.dark;
    let mut h = Harness::mount(host, host_view, size, dark);
    h.update(|_, _| {});
    h
}

fn clean(t: &str) -> String {
    t.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect()
}

fn all_text(h: &Harness<FakeHost>) -> String {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.text.or(e.label))
        .map(|t| clean(&t))
        .collect::<Vec<_>>()
        .join("\n")
}

fn timeline(value: Value) -> GenerationTimeline {
    serde_json::from_value(value).expect("timeline")
}

struct MinimalHost {
    snap: TranscriptSnapshot,
    ui: TranscriptUi,
    effects: Vec<TranscriptEffect>,
}

impl MinimalHost {
    fn new(messages: Vec<ChatMessage>) -> Self {
        Self {
            snap: TranscriptSnapshot { chat_id: "chat-min".into(), messages, ..TranscriptSnapshot::default() },
            ui: TranscriptUi::default(),
            effects: Vec::new(),
        }
    }
}

impl TranscriptSource for MinimalHost {
    fn transcript(&self) -> &TranscriptSnapshot {
        &self.snap
    }
}

impl TranscriptActions for MinimalHost {
    fn transcript_effect(&mut self, effect: TranscriptEffect, _tx: &mut Tx) {
        self.effects.push(effect);
    }
    fn provider_failure_action(&mut self, _message_id: &str, _action: ProviderFailureAction, _tx: &mut Tx) {}
    fn switch_model(&mut self, _tx: &mut Tx) {}
}

impl TranscriptClock for MinimalHost {
    fn now_ms(&self) -> f64 {
        0.0
    }
}

impl TranscriptHost for MinimalHost {
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.ui
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.ui
    }
    fn markdown_theme(&self) -> aiden_markdown::MarkdownTheme {
        aiden_markdown::MarkdownTheme::fallback(aiden_theme::Scheme::Light)
    }
}

#[test]
fn default_host_traits_return_no_live_timeline_and_no_image_consent() {
    let host = MinimalHost::new(Vec::new());
    assert!(host.live_timeline().is_none());
    assert!(!host.transcript_image_consented("chat-min:reply:start", "https://images.example/a.png"));
    assert!(matches!(
        host.transcript_image("chat-min:reply:start", "https://images.example/a.png"),
        ImageView::Placeholder { loading: false, error: None }
    ));
}

#[test]
fn live_timeline_renders_tool_steps_edge_progress_and_follows_bottom() {
    let mut host = FakeHost::new(
        "chat-live",
        FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Prepare a progress fixture file.", "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    host.snapshot.streaming_reasoning = Some("Plan the fixture.".into());
    host.snapshot.streaming_text = Some("I will write the fixture now.".into());
    host.snapshot.agent_activity = Some(AgentActivity {
        phase: AgentActivityPhase::Thinking,
        label: "Thinking".into(),
        mark: ActivityMark::TriStep,
        can_retry_now: None,
    });
    let mut h = mount_sized(host, (640.0, 320.0));
    assert!(all_text(&h).contains("I will write the fixture now."));
    assert!(h.by_key("agent-activity").is_some(), "thinking activity shows before tool step arrives");

    // Late tool-call identity arrives via TranscriptSource::live_timeline (snapshot.timeline stays None).
    h.update(|s, _| {
        assert!(s.snapshot.timeline.is_none());
        s.live_timeline = Some(timeline(json!({
            "version": 3,
            "generationId": "gen-1",
            "status": "running",
            "startedAt": 1,
            "steps": [
                {
                    "id": "think-1",
                    "order": 0,
                    "kind": "thinking",
                    "startedAt": 1,
                    "updatedAt": 2,
                    "finishedAt": 2,
                    "contentOffset": 0,
                    "reasoningStartOffset": 0,
                    "reasoningEndOffset": 17
                },
                {
                    "id": "tool-1",
                    "order": 1,
                    "kind": "tool",
                    "toolCallId": "write-proof",
                    "toolName": "write_file",
                    "label": "Write file",
                    "status": "pending",
                    "startedAt": 2,
                    "updatedAt": 2,
                    "contentOffset": 29
                }
            ]
        })));
        s.snapshot.agent_activity = Some(AgentActivity {
            phase: AgentActivityPhase::Working,
            label: "Preparing Write file".into(),
            mark: ActivityMark::QuadShuffle,
            can_retry_now: None,
        });
        sync(s);
    });
    h.settle();
    let preparing = h.by_role("status", "Preparing Write file");
    assert!(preparing.is_some(), "live edge renders Preparing Write file: {}", all_text(&h));
    assert!(h.by_key("agent-activity").is_none(), "generic activity steps aside for the live tool row");

    // Multiple steps stream and overflow the viewport while follow-bottom keeps it pinned.
    h.update(|s, _| {
        let mut steps = vec![
            json!({
                "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1, "updatedAt": 2,
                "finishedAt": 2, "contentOffset": 0, "reasoningStartOffset": 0, "reasoningEndOffset": 17
            }),
            json!({
                "id": "tool-1", "order": 1, "kind": "tool", "toolCallId": "write-proof",
                "toolName": "write_file", "label": "Write file", "status": "completed",
                "startedAt": 2, "updatedAt": 3, "finishedAt": 3, "target": "fixture.txt", "contentOffset": 29
            }),
        ];
        for i in 1..12u32 {
            steps.push(json!({
                "id": format!("tool-{}", i + 1), "order": i + 1, "kind": "tool",
                "toolCallId": format!("call-{i}"), "toolName": "read_file", "label": "Read file",
                "status": if i == 11 { "running" } else { "completed" },
                "startedAt": 3 + i, "updatedAt": 4 + i,
                "target": format!("src/file_{i}.rs"), "contentOffset": 29
            }));
        }
        s.live_timeline = Some(timeline(json!({
            "version": 3, "generationId": "gen-1", "status": "running", "startedAt": 1, "steps": steps
        })));
        s.snapshot.streaming_text = Some(format!(
            "I will write the fixture now.\n\n{}",
            (0..15)
                .map(|i| format!("Streaming paragraph {i} with enough detail to scroll."))
                .collect::<Vec<_>>()
                .join("\n\n")
        ));
        sync(s);
    });
    h.settle();
    assert!(all_text(&h).contains("Reading src/file_11.rs"), "{}", all_text(&h));
    assert_eq!(h.rt.scroll_at_bottom(SCROLL_KEY), Some(true), "follow-bottom stays pinned while streaming");
}

#[test]
fn image_consent_gating_respects_host_consent_and_shows_ts_copy() {
    let content = "![Architecture](https://images.example/arch.png)";
    let mut host = FakeHost::new(
        "chat-consent",
        FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Show diagram", "createdAt": 1 },
            { "id": "reply-1", "role": "assistant", "content": content, "createdAt": 2 }
        ])),
    );
    host.reduced = true;
    // Even if host_images has an entry, the view must NOT render it while transcript_image_consented is false.
    let scope = "chat-consent:reply:user-1";
    host.host_images.insert(
        (scope.to_owned(), "https://images.example/arch.png".to_owned()),
        ImageView::Loaded(solid_image(120, 80)),
    );

    let mut h = mount_sized(host, (800.0, 600.0));
    assert!(h.state().effects.is_empty(), "zero fetches before consent");
    assert_eq!(h.all_by_role("image").len(), 0, "no image drawn before consent");
    let text = all_text(&h);
    assert!(text.contains("Architecture (images.example)"), "TS placeholder copy: {text}");
    assert!(h.by_role("button", "Load image").is_some());

    // Once the host reports consent, the view displays the consented image without cross-chat leakage.
    h.update(|s, _| {
        s.host_image_consents.insert((scope.to_owned(), "https://images.example/arch.png".to_owned()));
        sync(s);
    });
    h.settle();
    assert_eq!(h.all_by_role("image").len(), 1);
    assert!(h.by_role("button", "Load image").is_none());

    h.update(|s, _| {
        s.snapshot.chat_id = "chat-other".into();
        sync(s);
    });
    h.settle();
    assert_eq!(h.all_by_role("image").len(), 0, "consent never crosses chats");
    assert!(h.by_role("button", "Load image").is_some());
}

#[test]
fn compaction_rows_render_from_live_and_saved_timelines() {
    let mut host = FakeHost::new(
        "chat-compact",
        FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Continue", "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    host.live_timeline = Some(timeline(json!({
        "version": 3,
        "generationId": "gen-compact",
        "status": "running",
        "startedAt": 1,
        "steps": [{
            "id": "compact-1", "order": 0, "kind": "tool", "toolCallId": "call-c1",
            "toolName": "compact_context", "label": "Compact context", "status": "running",
            "startedAt": 1, "updatedAt": 2
        }]
    })));
    let mut h = mount_sized(host, (800.0, 600.0));
    assert!(all_text(&h).contains("Compacting context"), "live compaction: {}", all_text(&h));
    assert_eq!(
        aiden_feature_transcript::list::host_row_keys(h.state()).len(),
        2,
        "the live timeline alone shows the live row"
    );

    // Settle into a saved message with compaction metrics, and a second message combining read + compaction.
    h.update(|s, _| {
        s.live_timeline = None;
        s.snapshot.messages = FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Continue", "createdAt": 1 },
            {
                "id": "assistant-1", "role": "assistant", "content": "Done compacting.", "createdAt": 2,
                "timeline": {
                    "version": 3, "generationId": "gen-compact", "status": "completed", "startedAt": 1, "finishedAt": 3,
                    "steps": [{
                        "id": "compact-1", "order": 0, "kind": "tool", "toolCallId": "call-c1",
                        "toolName": "compact_context", "label": "Compact context", "status": "completed",
                        "detail": "LLM · 8.2s · ~32000 → 12000 tokens",
                        "startedAt": 1, "updatedAt": 3, "finishedAt": 3, "contentOffset": 0
                    }]
                }
            },
            {
                "id": "assistant-2", "role": "assistant", "content": "Checked.", "createdAt": 3,
                "timeline": {
                    "version": 3, "generationId": "gen-2", "status": "completed", "startedAt": 4, "finishedAt": 6,
                    "steps": [
                        {
                            "id": "read-1", "order": 0, "kind": "tool", "toolCallId": "call-r1",
                            "toolName": "read_file", "label": "Read file", "status": "completed",
                            "target": "README.md", "startedAt": 4, "updatedAt": 5, "finishedAt": 5, "contentOffset": 0
                        },
                        {
                            "id": "compact-2", "order": 1, "kind": "tool", "toolCallId": "call-c2",
                            "toolName": "compact_context", "label": "Compact context", "status": "completed",
                            "detail": "pi-vcc · 0.4s · ~25000 → 6000 tokens",
                            "startedAt": 5, "updatedAt": 6, "finishedAt": 6, "contentOffset": 0
                        }
                    ]
                }
            }
        ]));
        sync(s);
    });
    h.settle();
    let text = all_text(&h);
    assert_eq!(text.matches("Compacted context").count(), 1, "lone compaction is one header line: {text}");
    assert!(text.contains("LLM · 8.2s · ~32000 → 12000 tokens"), "{text}");
    assert!(text.contains("Explored 1 file, compacted context"), "{text}");
}

#[test]
fn long_prompt_wraps_inside_column_folds_and_copies_in_full() {
    let token = format!("umbrelmcp_{}", "63d71902b67b06ef".repeat(8));
    let mut lines =
        vec![format!("Add my Umbrel to the global MCP config. The auth header is Authorization: Bearer {token}.")];
    for i in 1..=60 {
        lines.push(format!("Step {i}: check the server and report what you find."));
    }
    lines.push("END-OF-PROMPT".to_owned());
    let prompt = lines.join("\n");

    let mut host = FakeHost::new(
        "chat-fold",
        FakeHost::messages(json!([
            { "id": "prompt-1", "role": "user", "content": prompt, "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    let mut h = mount_sized(host, (640.0, 600.0));

    let stack = h.by_key(STACK_KEY).expect("stack").info;
    let gutter = column_gutter(640.0);
    let col_left = stack.rect[0] + gutter;
    let col_right = stack.rect[0] + stack.rect[2] - gutter;
    let bubble = h.by_key("message:prompt-1-bubble").expect("bubble").info;
    assert!(bubble.rect[0] >= col_left - 0.5, "bubble left {} >= col left {col_left}", bubble.rect[0]);
    assert!(bubble.rect[0] + bubble.rect[2] <= col_right + 0.5, "bubble right <= col right");

    let body_folded = h.by_key("message:prompt-1-body").expect("body").info;
    assert!(body_folded.text_cut, "folded prompt clips visually");
    assert!(body_folded.text.as_deref().is_some_and(|t| t.contains("END-OF-PROMPT")), "full text kept");
    let line_height = body_folded.text_style.as_ref().expect("body text style").line_height;
    assert!(body_folded.rect[3] <= line_height * 6.0 + 1.0, "folded to six lines: {}", body_folded.rect[3]);
    let toggle = h.by_role("button", "Show full message").expect("fold toggle");
    assert_eq!(toggle.info.expanded, Some(false), "the chevron reports it is collapsed");

    // Copy waits for the pointer, then sits in the bubble's top-right corner.
    let copy = h.by_key("message:prompt-1-copy").expect("copy").info;
    assert!(copy.opacity * copy.layer_opacity < 0.01, "copy hidden at rest: {}", copy.opacity * copy.layer_opacity);
    assert!(bubble.rect[0] + bubble.rect[2] - (copy.rect[0] + copy.rect[2]) <= 12.0, "copy at the right edge");
    assert!(copy.rect[1] - bubble.rect[1] <= 12.0, "copy at the top edge");
    h.rt.pointer_move(bubble.rect[0] + bubble.rect[2] / 2.0, bubble.rect[1] + bubble.rect[3] / 2.0);
    h.advance(400.0);
    let copy = h.by_key("message:prompt-1-copy").expect("copy").info;
    assert!(copy.opacity * copy.layer_opacity > 0.99, "copy shows on hover: {}", copy.opacity * copy.layer_opacity);

    // Copy in full while folded.
    assert!(h.click("message:prompt-1-copy"));
    assert_eq!(h.state().effects, vec![TranscriptEffect::CopyText(prompt.clone())]);

    // Unfold behind chevron and fold back.
    let toggle = h.by_role("button", "Show full message").expect("fold toggle");
    h.click_node(&toggle);
    let body_open = h.by_key("message:prompt-1-body").expect("body open").info;
    assert!(!body_open.text_cut);
    assert!(
        body_open.rect[3] > body_folded.rect[3] + line_height * 4.0,
        "unfolded height grows: {} vs {}",
        body_open.rect[3],
        body_folded.rect[3]
    );
    let show_less = h.by_role("button", "Show less").expect("Show less");
    assert_eq!(show_less.key(), "message:prompt-1-fold");
    assert_eq!(show_less.info.expanded, Some(true), "the chevron reports it is expanded");
    h.update(|_, tx| tx.scroll_into_view("message:prompt-1-fold"));
    h.settle();
    h.advance(1000.0);
    let show_less = h.by_role("button", "Show less").expect("Show less visible");
    h.click_node(&show_less);
    let toggle = h.by_role("button", "Show full message");
    assert!(toggle.is_some(), "Show less click failed; focused={:?}", h.focused());
    assert_eq!(toggle.unwrap().info.expanded, Some(false));
    let refolded = h.by_key("message:prompt-1-body").expect("body refolded").info;
    assert!(refolded.text_cut);
    assert!(refolded.rect[3] <= line_height * 6.0 + 1.0, "folded back to six lines: {}", refolded.rect[3]);
}

#[test]
fn sent_user_prompts_are_pointer_selectable() {
    let prompt = "Opened palette-chat-first with enough words to drag across.";
    let mut host = FakeHost::new(
        "chat-select",
        FakeHost::messages(json!([
            { "id": "prompt-1", "role": "user", "content": prompt, "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    let mut h = mount_sized(host, (800.0, 500.0));
    let body = h.by_key("message:prompt-1-body").expect("user body").info;
    let y = body.rect[1] + body.rect[3] / 2.0;
    h.rt.pointer_move(body.rect[0] + 2.0, y);
    h.rt.pointer_down(body.rect[0] + 2.0, y);
    h.rt.pointer_move(body.rect[0] + body.rect[2] - 2.0, y);
    h.rt.pointer_up(body.rect[0] + body.rect[2] - 2.0, y);
    h.rt.frame(0.0);
    let (selected_key, range) = h.rt.text_selection().expect("pointer drag selects sent user prompt");
    assert!(selected_key.ends_with("message:prompt-1-body"), "selected key {selected_key}");
    let selected = &prompt[range];
    assert!(selected.len() > prompt.len() / 2, "selected={selected:?}");
    assert!(prompt.contains(selected.trim()));
}

#[test]
fn older_content_is_reachable_copyable_and_keyboard_navigable_with_reduced_motion() {
    let messages: Vec<Value> = (0..60)
        .map(|i| {
            json!({
                "id": format!("history-{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("History marker {i}.\n\n{}", "A stable historical paragraph. ".repeat(6)),
                "createdAt": i + 1
            })
        })
        .collect();
    let mut host = FakeHost::new("chat-long", FakeHost::messages(Value::Array(messages)));
    host.reduced = true;
    let mut h = mount_sized(host, (800.0, 500.0));
    assert!(all_text(&h).contains("History marker 59."));
    assert_eq!(h.rt.scroll_at_bottom(SCROLL_KEY), Some(true));

    // Scroll to the top so the oldest row mounts and its copy action is keyboard-reachable.
    h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, 0.0));
    h.advance(50.0);
    h.update(|s, _| {
        s.now += JUMP_BUTTON_SHOW_DELAY_MS;
        sync(s);
    });
    h.advance(50.0);
    assert!(all_text(&h).contains("History marker 0."), "oldest row reachable after scrolling up");

    h.focus("message:history-0-copy");
    assert_eq!(h.focused().as_deref(), Some("message:history-0-copy"));
    h.press("Space");
    assert!(
        h.state().effects.iter().any(|e| matches!(e, TranscriptEffect::CopyText(t) if t.contains("History marker 0."))),
        "keyboard Space copies oldest row: {:?}",
        h.state().effects
    );

    // Jump to bottom lands immediately under reduced motion.
    let jump = h.by_role("button", "Scroll to bottom").expect("jump button");
    h.click_node(&jump);
    h.settle();
    assert_eq!(h.rt.scroll_at_bottom(SCROLL_KEY), Some(true));
    assert!(all_text(&h).contains("History marker 59."));
}

#[test]
fn view_with_chrome_preserves_stack_under_empty_chrome() {
    let mut host = FakeHost::new("chat-empty-chrome", Vec::new());
    sync(&mut host);
    let mut h =
        Harness::mount(host, |s, cx| view_with_chrome(s, cx, TranscriptChrome::default()), (800.0, 600.0), false);
    h.settle();
    assert!(h.by_key(TRANSCRIPT_KEY).is_some());
    assert!(h.by_key(STACK_KEY).is_some());
}

/// A right-clicked link's menu opens where the pointer was (`link-opener.tsx` `setMenu({ x:
/// event.clientX, y: event.clientY })`), not at a fixed corner of the transcript.
#[test]
fn link_context_menu_opens_at_the_right_clicked_point() {
    let mut host = FakeHost::new(
        "chat-links",
        FakeHost::messages(json!([
            { "id": "user-1", "role": "user", "content": "Where are the docs?", "createdAt": 1 },
            {
                "id": "assistant-1",
                "role": "assistant",
                "content": "Some filler text first, then the [reference docs](https://example.com/docs) for you.",
                "createdAt": 2
            }
        ])),
    );
    host.reduced = true;
    let mut h = mount_sized(host, (900.0, 700.0));

    let link = h.by_role("link", "reference docs").expect("the markdown link renders");
    let (x, y) = link.center();
    assert!(x > 100.0 && y > 60.0, "the link sits away from the top-left inset ({x}, {y})");
    h.rt.secondary_down(x, y);
    h.rt.secondary_up(x, y);
    h.settle();

    let menu = h.by_key(LINK_CONTEXT_MENU_KEY).expect("the link menu opens");
    let [left, top, ..] = menu.info.rect;
    assert!((left - x).abs() <= 12.0, "menu left {left} starts at the pointer x {x}");
    assert!((top - y).abs() <= 12.0, "menu top {top} starts at the pointer y {y}");
}
