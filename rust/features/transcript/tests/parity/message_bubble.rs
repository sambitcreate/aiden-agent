//! port-of: renderer/components/message-bubble.test.tsx

use aiden_feature_transcript::bubble;
use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_feature_transcript::strings::from_lead_chat_label;
use aiden_feature_transcript::{TranscriptHost, TranscriptSource};
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::{Value, json};

use crate::support::{H, all_text, count, host, messages, mount, nodes, timeline, top_of, wait};

/// One bubble mounted alone, as the TS tests render `<MessageBubble>`.
struct Bubble {
    host: FakeHost,
    show_copy: bool,
}

aiden_feature_transcript::delegate_transcript_host!(Bubble, host);

fn bubble_view(s: &Bubble, _cx: &mut Cx<Bubble>) -> El {
    let theme = s.markdown_theme();
    let message = &s.transcript().messages[0];
    rune::col().w_full().child(bubble::user_message(s, "message:m", message, None, s.show_copy, &theme))
}

fn render_bubble(message: Value, show_copy: bool) -> Harness<Bubble> {
    let host = FakeHost::new("chat-1", messages(json!([message])));
    let mut h = Harness::mount(Bubble { host, show_copy }, bubble_view, (900.0, 1200.0), false);
    h.update(|_, _| {});
    h
}

fn bubble_text(h: &Harness<Bubble>) -> String {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text.or(e.label)).collect::<Vec<_>>().join("\n")
}

fn copy_buttons<S>(h: &Harness<S>) -> usize {
    h.all_by_role("button").iter().filter(|b| b.name() == Some("Copy message")).count()
}

fn png_attachment(id: &str) -> Value {
    json!({ "id": id, "name": "preview.png", "mimeType": "image/png", "kind": "image", "size": 68, "data": "iVBORw0KGgo=" })
}

/// Reasoning headers (role button, keyed `…-header`) top to bottom: (label, top).
fn reasoning_headers(h: &H) -> Vec<(String, f32)> {
    h.elements()
        .into_iter()
        .filter(|e| {
            !e.inert
                && e.role == "button"
                && e.label.is_some()
                && e.key.as_deref().is_some_and(|k| k.contains("-reasoning") && k.ends_with("-header"))
        })
        .map(|e| (e.label.unwrap_or_default(), e.rect[1]))
        .collect()
}

/// Reasoning labels shimmer (`{row}-…-label-shimmer`).
fn shimmering(h: &H) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-label-shimmer")))
}

/// Activity feed disclosures (`…-header`, excluding `…-reasoning-header`).
fn feed_headers(h: &H) -> Vec<rune::ElementInfo> {
    h.elements()
        .into_iter()
        .filter(|e| {
            !e.inert
                && e.role == "button"
                && e.key.as_deref().is_some_and(|k| k.ends_with("-header") && !k.contains("-reasoning"))
        })
        .collect()
}

/// Images shown inline (not leaving).
fn images<S>(h: &Harness<S>) -> usize {
    h.elements().iter().filter(|e| e.role == "image" && !e.inert && !e.exiting).count()
}

/// ts: user messages render only safe skill provenance
#[test]
fn user_messages_render_only_safe_skill_provenance() {
    let h = render_bubble(
        json!({ "id": "m", "role": "user", "content": "Inspect this.", "createdAt": 1,
                "skill": { "version": 1, "name": "Review", "source": "workspace" } }),
        true,
    );
    let text = bubble_text(&h);
    assert!(text.contains("Review"));
    assert!(text.contains("Review, workspace skill"), "{text}");
    for hidden in ["invocationId", "instructions", "SKILL.md"] {
        assert!(!text.contains(hidden));
    }
}

/// ts: legacy messages render unchanged without provenance
#[test]
fn legacy_messages_render_unchanged_without_provenance() {
    let h = render_bubble(json!({ "id": "m", "role": "user", "content": "Legacy message", "createdAt": 1 }), true);
    let text = bubble_text(&h);
    assert!(text.contains("Legacy message"));
    assert!(!text.contains("skill"));
    assert!(h.by_key("message:m-skill").is_none());
}

/// ts: a message Aiden Live sent shows By voice under it in the transcript; typed ones do not
#[test]
fn a_voice_message_shows_by_voice_under_it_typed_ones_do_not() {
    let h = mount(host(json!([
        { "id": "voice-1", "role": "user", "content": "Check the reset page too.", "inputSource": "voice", "createdAt": 1 },
        { "id": "typed-1", "role": "user", "content": "And the login page.", "createdAt": 2 },
    ])));
    assert_eq!(all_text(&h).matches("By voice").count(), 1);
    let (voice, label, typed) =
        (top_of(&h, "Check the reset page too."), top_of(&h, "By voice"), top_of(&h, "And the login page."));
    assert!(voice < label && label < typed, "the label sits with the voice message, not the typed one");
}

/// ts: in a chat another chat started, messages that chat sent say where they came from; the person's do not
#[test]
fn lead_chat_messages_say_where_they_came_from() {
    let list = |label: Option<String>| {
        let mut fake = host(json!([
            { "id": "lead-1", "role": "user", "content": "Run the test suite and report.", "fromLeadChat": true, "createdAt": 1 },
            { "id": "typed-1", "role": "user", "content": "Also check lint.", "createdAt": 2 },
        ]));
        fake.snapshot.lead_chat_label = label;
        mount(fake)
    };
    let h = list(Some(from_lead_chat_label(Some("Release prep"))));
    assert_eq!(all_text(&h).matches("From \u{201c}Release prep\u{201d}").count(), 1);
    let (sent, label, typed) = (
        top_of(&h, "Run the test suite and report."),
        top_of(&h, "From \u{201c}Release prep\u{201d}"),
        top_of(&h, "Also check lint."),
    );
    assert!(sent < label && label < typed, "the label sits with the lead's message, not the person's");
    // A lead chat that was deleted is still named as the chat that started this one.
    assert!(all_text(&list(Some(from_lead_chat_label(None)))).contains("From the chat that started this one"));
    // Without lineage (an ordinary chat), nothing is labelled.
    assert!(!all_text(&list(None)).contains("From "));
}

/// ts: a long prompt folds behind a chevron but keeps its whole text and one full copy
#[test]
fn a_long_prompt_folds_but_keeps_its_whole_text_and_one_full_copy() {
    let content = format!("Please review this.\n{}END-OF-PROMPT", "The tail of a long pasted log line. ".repeat(20));
    let mut h = render_bubble(json!({ "id": "m", "role": "user", "content": content, "createdAt": 1 }), true);
    let toggle = h.by_role("button", "Show full message").expect("a long prompt offers a disclosure");
    assert_eq!(toggle.key(), "message:m-fold");
    let states = h.tree().to_string();
    assert!(!states.contains("\"expanded\""), "collapsed: {states}");
    let body = node_of(&h, "message:m-body");
    assert!(
        body.text.as_deref().is_some_and(|t| t.contains("END-OF-PROMPT")),
        "selection and Find still get every word"
    );
    assert!(body.text_cut, "folded to its first lines");
    assert_eq!(copy_buttons(&h), 1);
    h.click_node(&toggle);
    assert!(h.by_role("button", "Show less").is_some());
    assert!(!node_of(&h, "message:m-body").text_cut);
}

fn node_of<S>(h: &Harness<S>, key: &str) -> rune::ElementInfo {
    h.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no element {key}"))
}

/// ts: a short prompt shows no chevron, and a surface with its own copy action can drop the bubble's
#[test]
fn a_short_prompt_shows_no_chevron_and_show_copy_false_drops_copy() {
    let short =
        render_bubble(json!({ "id": "m", "role": "user", "content": "Say hello to my Umbrel.", "createdAt": 1 }), true);
    assert!(short.by_key("message:m-fold").is_none());
    assert!(!node_of(&short, "message:m-body").text_cut);
    assert_eq!(copy_buttons(&short), 1);
    // Bot rows copy from their own message menu, so the bubble adds no second Copy.
    let bot = render_bubble(json!({ "id": "m", "role": "user", "content": "Say hello.", "createdAt": 1 }), false);
    assert_eq!(copy_buttons(&bot), 0);
}

/// ts: user messages autolink web URLs without swallowing punctuation
#[test]
fn user_messages_autolink_web_urls_without_swallowing_punctuation() {
    let h = render_bubble(
        json!({ "id": "m", "role": "user", "content": "Review (https://github.com/openai/codex/pull/247), then https://example.com/docs.", "createdAt": 1 }),
        true,
    );
    let mut links = Vec::new();
    collect_links(&h.a11y(), &mut links);
    // The closing parenthesis and the full stop stay prose, outside the links.
    assert_eq!(links, ["https://github.com/openai/codex/pull/247", "https://example.com/docs"]);
    assert!(bubble_text(&h).contains("), then https://example.com/docs."));
}

fn collect_links(node: &Value, out: &mut Vec<String>) {
    if node["role"] == "link"
        && let Some(url) = node["url"].as_str()
    {
        out.push(url.to_owned());
    }
    for child in node["children"].as_array().into_iter().flatten() {
        collect_links(child, out);
    }
}

/// ts: saved reasoning disclosures stay in order around tools and prose
#[test]
fn saved_reasoning_disclosures_stay_in_order_around_tools_and_prose() {
    let t = json!({
        "version": 3, "generationId": "stream-1", "status": "completed", "startedAt": 1, "finishedAt": 5,
        "steps": [
            { "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1, "updatedAt": 2,
              "finishedAt": 2, "contentOffset": 0, "reasoningStartOffset": 0, "reasoningEndOffset": 5 },
            { "id": "tool-1", "order": 1, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
              "label": "Read file", "status": "completed", "startedAt": 2, "updatedAt": 3, "finishedAt": 3, "contentOffset": 0 },
            { "id": "think-2", "order": 2, "kind": "thinking", "startedAt": 3, "updatedAt": 4,
              "finishedAt": 4, "contentOffset": 7, "reasoningStartOffset": 7, "reasoningEndOffset": 13 },
        ],
    });
    let h = mount(host(json!([{ "id": "assistant-1", "role": "assistant", "content": "Before.After.",
        "reasoning": "First\n\nSecond", "timeline": t, "createdAt": 1 }])));
    let thoughts = reasoning_headers(&h);
    assert_eq!(thoughts.len(), 2, "{thoughts:?}");
    let feeds: Vec<f32> = feed_headers(&h).into_iter().map(|e| e.rect[1]).collect();
    assert_eq!(feeds.len(), 1, "one activity feed");
    let feed = feeds[0];
    assert!(thoughts[0].1 < feed);
    assert!(feed < top_of(&h, "Before."));
    assert!(top_of(&h, "Before.") < thoughts[1].1);
    assert!(thoughts[1].1 < top_of(&h, "After."));
}

fn summary_turn() -> Value {
    json!([
        { "id": "user-1", "role": "user", "content": "Summarize", "createdAt": 1 },
        { "id": "assistant-1", "role": "assistant", "content": "Here is the summary.", "createdAt": 2,
          "model": "claude-sonnet-4-5",
          "turnStats": { "version": 1, "startedAt": 10000, "finishedAt": 22400,
            "usage": { "input": 1200, "output": 830, "cacheRead": 11200, "cacheWrite": 0, "total": 13230, "requests": 2 } } },
    ])
}

/// ts: a settled response carries a turn footer; the live response does not
#[test]
fn a_settled_response_carries_a_turn_footer_the_live_response_does_not() {
    let mut fake = host(summary_turn());
    fake.snapshot.streaming_text = Some("Still writing".into());
    let mut h = mount(fake);
    wait(&mut h, 1_000.0);
    let footers: Vec<_> = h.all_by_role("note");
    assert_eq!(footers.len(), 1);
    // The footer belongs to the settled answer, ahead of the live one.
    let at = footers[0].info.rect[1];
    assert!(at > top_of(&h, "Here is the summary."));
    assert!(at < top_of(&h, "Still writing"));
    let shown: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.rect[1] >= at - 1.0 && e.rect[1] <= at + footers[0].info.rect[3])
        .filter_map(|e| e.text)
        .collect();
    let line = shown.join(" ");
    assert!(line.contains("12s"), "{line}");
    assert!(line.contains("claude-sonnet-4-5"));
    assert!(line.contains("12.4k in · 830 out"), "{line}");
    assert_eq!(
        footers[0].name(),
        Some(
            "Response details: Took 12s, Model claude-sonnet-4-5, 12,400 input tokens, 11,200 from cache, 830 output tokens across 2 requests."
        )
    );
}

/// ts: a response with no known facts renders no empty footer
#[test]
fn a_response_with_no_known_facts_renders_no_empty_footer() {
    let h = mount(host(
        json!([{ "id": "assistant-1", "role": "assistant", "content": "Imported answer.", "createdAt": 1 }]),
    ));
    assert!(h.all_by_role("note").is_empty());
}

/// ts: the reasoning shimmer returns for a later open thinking step after prose
#[test]
fn the_reasoning_shimmer_returns_for_a_later_open_thinking_step_after_prose() {
    let mut fake = host(json!([]));
    fake.snapshot.streaming_text = Some("Here is what I found.".into());
    fake.snapshot.streaming_reasoning = Some("First thought".into());
    fake.snapshot.timeline = Some(timeline(json!({
        "version": 3, "generationId": "generation-1", "status": "running", "startedAt": 1,
        "steps": [
            { "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1, "updatedAt": 2, "finishedAt": 2, "durationMs": 1000 },
            { "id": "tool-1", "order": 1, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file", "label": "Read file",
              "status": "completed", "startedAt": 2, "updatedAt": 3, "finishedAt": 3 },
            { "id": "think-2", "order": 2, "kind": "thinking", "startedAt": 3, "updatedAt": 3 },
        ],
    })));
    let h = mount(fake);
    // The block header shimmers again for the reopened stretch even though the turn already has prose.
    assert!(shimmering(&h));
    assert!(reasoning_headers(&h).iter().any(|(l, _)| l == "Thinking"));
    assert!(!all_text(&h).contains("Thinking…"));
}

/// ts: settled reasoning uses one duration-labelled disclosure without an activity duplicate
#[test]
fn settled_reasoning_uses_one_duration_labelled_disclosure() {
    let mut fake = host(json!([]));
    fake.snapshot.streaming_text = Some("Answer".into());
    fake.snapshot.streaming_reasoning = Some("Stored thought".into());
    fake.snapshot.timeline = Some(timeline(json!({
        "version": 3, "generationId": "generation-1", "status": "completed", "startedAt": 1, "finishedAt": 2,
        "steps": [{ "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1, "updatedAt": 2, "finishedAt": 2,
                    "durationMs": 1000, "contentOffset": 0 }],
    })));
    let h = mount(fake);
    let headers = reasoning_headers(&h);
    assert_eq!(headers.len(), 1, "{headers:?}");
    assert_eq!(headers[0].0, "Thought briefly");
    assert!(feed_headers(&h).is_empty(), "no activity duplicate");
    assert!(!all_text(&h).contains("Thinking"));
    assert!(!shimmering(&h));
}

/// ts: legacy active image MIME is rendered as a file card instead of inline content
#[test]
fn legacy_active_image_mime_is_rendered_as_a_file_card() {
    let h = render_bubble(
        json!({ "id": "m", "role": "user", "content": "", "createdAt": 1,
                "attachments": [{ "id": "legacy-svg", "name": "legacy.svg", "mimeType": "image/svg+xml", "kind": "image",
                                  "size": 46, "data": "PHN2Zy8+" }] }),
        true,
    );
    assert!(bubble_text(&h).contains("legacy.svg"));
    assert_eq!(images(&h), 0, "never drawn inline");
}

/// ts: an image that fails browser decoding degrades to the safe attachment card
#[test]
fn an_image_that_fails_decoding_degrades_to_the_safe_attachment_card() {
    let message =
        json!({ "id": "m", "role": "user", "content": "", "createdAt": 1, "attachments": [png_attachment("image-1")] });
    let mut h = render_bubble(message, true);
    h.update(|s, _| {
        s.host.images.insert("image-1".into(), Some(solid_image(1, 1)));
    });
    assert_eq!(images(&h), 1, "a decoded image shows inline");
    h.update(|s, _| {
        s.host.images.insert("image-1".into(), None);
    });
    assert_eq!(images(&h), 0);
    assert!(bubble_text(&h).contains("preview.png"), "the file card names it");
}

/// ts: assistant prose and activity render in chronological order with one copy action
#[test]
fn assistant_prose_and_activity_render_in_chronological_order_with_one_copy_action() {
    let tool = |order: u32, offset: usize, name: &str, target: &str| {
        json!({ "id": format!("tool-{}", order + 1), "order": order, "kind": "tool", "toolCallId": format!("call-{}", order + 1),
                "toolName": name, "label": name, "status": "completed", "startedAt": order + 1, "updatedAt": order + 1,
                "finishedAt": order + 1, "contentOffset": offset, "target": target })
    };
    let t = json!({ "version": 3, "generationId": "generation-1", "status": "completed", "startedAt": 1, "finishedAt": 3,
        "steps": [tool(0, "Before.".len(), "read_file", "first.txt"), tool(1, "Before.\n\nBetween.".len(), "edit_file", "second.txt")] });
    let h = mount(host(json!([{ "id": "assistant-1", "role": "assistant", "content": "Before.\n\nBetween.\n\nAfter.",
        "createdAt": 1, "timeline": t }])));
    // Settled work folds; the reader opens each stretch to see its targets.
    let mut h = h;
    let keys: Vec<String> = feed_headers(&h).into_iter().filter_map(|e| e.key).collect();
    assert_eq!(keys.len(), 2, "one stretch of work between each pair of paragraphs");
    for key in keys {
        h.click(&key);
    }
    let order = ["Before.", "first.txt", "Between.", "second.txt", "After."].map(|n| top_of(&h, n));
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    assert_eq!(copy_buttons(&h), 1);
}

/// ts: persisted assistant failure renders once with fixed private-safe copy
#[test]
fn persisted_assistant_failure_renders_once_with_fixed_private_safe_copy() {
    let h = mount(host(
        json!([{ "id": "assistant-failed", "role": "assistant", "content": "Saved partial response", "createdAt": 1,
        "providerFailure": { "version": 1, "category": "network", "attempts": 2, "retryExhausted": true } }]),
    ));
    assert_eq!(h.all_by_role("alert").len(), 1);
    let text = all_text(&h);
    assert_eq!(text.matches("Generation failed").count(), 1, "{text}");
    assert!(text.to_lowercase().contains("after retrying"), "{text}");
}

/// ts: a live generation error is announced as an alert with its reason
#[test]
fn a_live_generation_error_is_announced_as_an_alert_with_its_reason() {
    let mut fake = host(json!([]));
    fake.snapshot.error = Some("The model server closed the connection.".into());
    let h = mount(fake);
    let alert = h.all_by_role("alert");
    assert_eq!(alert.len(), 1);
    let a = alert[0].info.rect;
    let inside: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.rect[1] >= a[1] && e.rect[1] + e.rect[3] <= a[1] + a[3] + 0.5)
        .filter_map(|e| e.text)
        .collect();
    let inside = inside.join("\n");
    assert!(
        inside.contains("The model server closed the connection."),
        "the failure reason sits inside the alert region"
    );
    assert!(inside.contains("Generation failed"));
}

fn fork_list(can_fork: bool, busy: Option<&str>) -> H {
    let mut fake = host(json!([
        { "id": "user-1", "role": "user", "content": "First question", "createdAt": 1 },
        { "id": "assistant-1", "role": "assistant", "content": "First answer", "createdAt": 2 },
        { "id": "user-2", "role": "user", "content": "Second question", "createdAt": 3 },
    ]));
    fake.snapshot.streaming_text = Some("Still writing".into());
    fake.snapshot.can_fork = can_fork;
    fake.snapshot.fork_busy_reason = busy.map(str::to_owned);
    mount(fake)
}

/// ts: settled turns offer fork actions only when the chat can fork
#[test]
fn settled_turns_offer_fork_actions_only_when_the_chat_can_fork() {
    let enabled = fork_list(true, None);
    // Each sent prompt can be edited in a fork; only the settled reply forks after itself.
    assert_eq!(count(&enabled, "button", "Edit in fork"), 2);
    assert_eq!(count(&enabled, "button", "Fork from here"), 1);
    let fork_at = enabled.by_role("button", "Fork from here").unwrap().info.rect[1];
    assert!(fork_at > top_of(&enabled, "First answer"));
    assert!(fork_at < top_of(&enabled, "Second question"));
    assert!(
        !nodes(&enabled)
            .iter()
            .any(|(_, n, s)| (n == "Fork from here" || n == "Edit in fork") && s.iter().any(|x| x == "disabled"))
    );

    let busy = fork_list(true, Some("Finish the current response"));
    let disabled: Vec<_> = nodes(&busy).into_iter().filter(|(_, _, s)| s.iter().any(|x| x == "disabled")).collect();
    assert_eq!(disabled.len(), 3, "{disabled:?}");
    assert_eq!(busy.a11y().to_string().matches("Finish the current response").count(), 3);

    let none = fork_list(false, None);
    assert_eq!(count(&none, "button", "Edit in fork") + count(&none, "button", "Fork from here"), 0);
}

/// ts: settled replies without prose still offer Fork from here
#[test]
fn settled_replies_without_prose_still_offer_fork_from_here() {
    let tool_only = json!({ "version": 3, "generationId": "generation-tool-only", "status": "completed", "startedAt": 1,
        "steps": [{ "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
                    "label": "Read file", "status": "completed", "startedAt": 1, "updatedAt": 2, "finishedAt": 2 }] });
    let mut fake = host(json!([
        { "id": "user-1", "role": "user", "content": "Draw it", "createdAt": 1 },
        { "id": "assistant-image", "role": "assistant", "content": "", "createdAt": 2, "attachments": [png_attachment("image-1")] },
        { "id": "user-2", "role": "user", "content": "Check the file", "createdAt": 3 },
        { "id": "assistant-tool", "role": "assistant", "content": "", "createdAt": 4, "timeline": tool_only },
    ]));
    fake.snapshot.can_fork = true;
    let h = mount(fake);
    assert_eq!(count(&h, "button", "Fork from here"), 2);
    // With no prose there is nothing to copy; only the two prompts keep Copy.
    assert_eq!(copy_buttons(&h), 2);
    let copy_keys: Vec<String> = h
        .all_by_role("button")
        .into_iter()
        .filter(|b| b.name() == Some("Copy message"))
        .map(|b| b.key().to_owned())
        .collect();
    assert!(
        copy_keys.iter().all(|k| !k.contains("assistant-image") && !k.contains("assistant-tool")),
        "neither prose-less reply offers Copy: {copy_keys:?}"
    );
    assert!(copy_keys.iter().any(|k| k.contains("user-1")), "the first prompt keeps Copy: {copy_keys:?}");
    assert!(copy_keys.iter().any(|k| k.contains("user-2")), "the second prompt keeps Copy: {copy_keys:?}");
}

fn rich_link_triggers<S>(h: &Harness<S>) -> Vec<rune::ElementInfo> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && e.key.as_deref().is_some_and(|k| k.contains("-rich-link-")))
        .collect()
}

/// ts: assistant links show provider context while keeping their original anchors
#[test]
fn assistant_links_show_provider_context_while_keeping_their_original_anchors() {
    let href = "https://github.com/openai/codex/pull/247?utm_source=test#files";
    let h = mount(host(json!([
        { "id": "a1", "role": "assistant", "content": format!("Created [PR #247]({href})"), "createdAt": 1 }
    ])));
    let triggers = rich_link_triggers(&h);
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].label.as_deref(), Some("GitHub Pull request"));
    assert!(
        triggers[0].help.as_deref().is_some_and(|m| m.starts_with("rich-link:github:pull-request:")),
        "{:?}",
        triggers[0].help
    );
    let mut links = Vec::new();
    collect_links(&h.a11y(), &mut links);
    assert_eq!(links, [href]);
}

/// ts: unsupported assistant links and links in code remain ordinary
#[test]
fn unsupported_assistant_links_and_links_in_code_remain_ordinary() {
    let h = mount(host(json!([
        {
            "id": "a1",
            "role": "assistant",
            "content": "[Example](https://example.com) `https://github.com/openai/codex/pull/1`",
            "createdAt": 1
        }
    ])));
    let mut links = Vec::new();
    collect_links(&h.a11y(), &mut links);
    assert_eq!(links, ["https://example.com"]);
    assert!(rich_link_triggers(&h).is_empty());
}

/// ts: shared Markdown stays unchanged until a chat message opts into rich links
#[test]
fn shared_markdown_stays_unchanged_until_a_chat_message_opts_into_rich_links() {
    let h = Harness::mount(
        (),
        |_, _| {
            let theme = aiden_markdown::MarkdownTheme::fallback(aiden_theme::Scheme::Light);
            aiden_markdown::ChatMarkdown::<()>::new("shared-md", "[PR](https://github.com/openai/codex/pull/247)")
                .build(&theme)
        },
        (900.0, 400.0),
        false,
    );
    let mut links = Vec::new();
    collect_links(&h.a11y(), &mut links);
    assert_eq!(links, ["https://github.com/openai/codex/pull/247"]);
    assert!(rich_link_triggers(&h).is_empty());
}

/// ts: one message renders at most fifty rich preview triggers
#[test]
fn one_message_renders_at_most_fifty_rich_preview_triggers() {
    let content =
        (1..=51).map(|i| format!("[PR {i}](https://github.com/openai/codex/pull/{i})")).collect::<Vec<_>>().join(" ");
    let h = mount(host(json!([{ "id": "a1", "role": "assistant", "content": content, "createdAt": 1 }])));
    assert_eq!(rich_link_triggers(&h).len(), 50);
    let mut links = Vec::new();
    collect_links(&h.a11y(), &mut links);
    assert_eq!(links.len(), 51);
}

/// ts: persisted assistant images render inline with an accessible preview action
#[test]
fn persisted_assistant_images_render_inline_with_an_accessible_preview_action() {
    let mut fake = host(json!([
        {
            "id": "assistant-image",
            "role": "assistant",
            "content": "",
            "createdAt": 1,
            "attachments": [png_attachment("image-1")]
        }
    ]));
    fake.images.insert("image-1".to_owned(), Some(solid_image(4, 4)));
    let h = mount(fake);
    assert_eq!(images(&h), 1);
    let trigger = h.by_role("button", "Open preview.png preview").expect("accessible preview action");
    assert!(trigger.key().contains("attachment-image-1-preview"));
    assert!(!h.a11y().to_string().contains("file://"));
}

/// ts: image-only live Pi artifacts render before assistant prose exists
#[test]
fn image_only_live_pi_artifacts_render_before_assistant_prose_exists() {
    let mut fake = host(json!([]));
    fake.snapshot.streaming_text = Some(String::new());
    fake.snapshot.streaming_artifacts = vec![serde_json::from_value(png_attachment("live-image")).unwrap()];
    fake.images.insert("live-image".to_owned(), Some(solid_image(4, 4)));
    let h = mount(fake);
    assert_eq!(images(&h), 1);
    assert!(h.by_role("button", "Open preview.png preview").is_some());
}

/// ts: preview focus follows the same attachment across live-to-persisted handoff
#[test]
fn preview_focus_follows_the_same_attachment_across_live_to_persisted_handoff() {
    use aiden_feature_transcript::attachments::resolve_attachment_preview_trigger;

    let original = "reply:user-1-attachment-image-1-preview";
    assert_eq!(resolve_attachment_preview_trigger("image-1", Some(original), true, &[]), Some(original.to_owned()),);

    let persisted = "reply:user-1~1-attachment-image-1-preview".to_owned();
    assert_eq!(
        resolve_attachment_preview_trigger("image-1", Some(original), false, std::slice::from_ref(&persisted)),
        Some(persisted),
    );
}

/// ts: assistant images follow chronological prose and display activity
#[test]
fn assistant_images_follow_chronological_prose_and_display_activity() {
    let content = "I rendered the preview.";
    let tl = json!({
        "version": 3,
        "generationId": "generation-with-image",
        "status": "completed",
        "startedAt": 1,
        "finishedAt": 2,
        "steps": [{
            "id": "display-step",
            "order": 0,
            "kind": "tool",
            "toolCallId": "display-call",
            "toolName": "display_image",
            "label": "Display Image",
            "status": "completed",
            "startedAt": 1,
            "updatedAt": 2,
            "finishedAt": 2,
            "contentOffset": content.len(),
            "target": "preview.png"
        }]
    });
    let mut fake = host(json!([{
        "id": "assistant-image-order",
        "role": "assistant",
        "content": content,
        "createdAt": 1,
        "timeline": tl,
        "attachments": [png_attachment("image-1")]
    }]));
    fake.images.insert("image-1".to_owned(), Some(solid_image(4, 4)));
    let h = mount(fake);
    let prose_top = top_of(&h, content);
    let activity_top = feed_headers(&h)[0].rect[1];
    let image_top = h.by_role("button", "Open preview.png preview").unwrap().info.rect[1];
    assert!(prose_top < activity_top, "prose ({prose_top}) before activity ({activity_top})");
    assert!(activity_top < image_top, "activity ({activity_top}) before image ({image_top})");
}

/// ts: a fork's summary card sits after its last copied message
#[test]
fn a_forks_summary_card_sits_after_its_last_copied_message() {
    let mut fake = host(json!([
        { "id": "user-1", "role": "user", "content": "Copied question", "createdAt": 1 },
        { "id": "assistant-1", "role": "assistant", "content": "Copied answer", "createdAt": 2 },
        { "id": "user-2", "role": "user", "content": "New question in the fork", "createdAt": 3 }
    ]));
    fake.fork_summary = Some((
        "assistant-1".to_owned(),
        std::rc::Rc::new(|| rune::el().key("fork-summary").role("complementary").child(rune::text("Summary"))),
    ));
    let h = mount(fake);
    let cards: Vec<_> = h.elements().into_iter().filter(|e| e.key.as_deref() == Some("fork-summary")).collect();
    assert_eq!(cards.len(), 1);
    let card_top = cards[0].rect[1];
    assert!(card_top > top_of(&h, "Copied answer"), "card after copied answer");
    assert!(card_top < top_of(&h, "New question in the fork"), "card before new fork question");
}

/// ts: user messages render read-only grabbed element chips and filter linked grab thumbnails from MessageAttachments
#[test]
fn user_messages_render_read_only_grabbed_element_chips_and_filter_linked_grab_thumbnails_from_message_attachments() {
    use aiden_feature_transcript::attachments::partition_message_attachments;
    use aiden_protocol::Attachment;

    let thumb_val = png_attachment("grab-thumb_el-hero");
    let photo_val = png_attachment("user-photo-1");
    let thumb: Attachment = serde_json::from_value(thumb_val.clone()).unwrap();
    let photo: Attachment = serde_json::from_value(photo_val.clone()).unwrap();

    let att_slice = [thumb, photo];
    let partitioned = partition_message_attachments(&att_slice);
    let image_ids: Vec<&str> = partitioned.images.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(image_ids, vec!["user-photo-1"], "grab-thumb_* is omitted from generic image attachment partitioning");

    let element = json!({
        "version": 1,
        "id": "el-hero",
        "label": "<LandingHeroClient />",
        "framework": "react",
        "componentName": "LandingHeroClient",
        "tagName": "section",
        "selector": "main > section.hero",
        "htmlSnippet": "<section></section>",
        "boundingBox": { "x": 0, "y": 0, "width": 640, "height": 240 },
        "pageUrl": "http://localhost:3000/",
        "thumbnailAttachmentId": "grab-thumb_el-hero",
        "capturedAt": 1
    });

    let mut fake = FakeHost::new(
        "chat-1",
        messages(json!([{
            "id": "m",
            "role": "user",
            "content": "Tighten the spacing here.",
            "attachments": [thumb_val, photo_val],
            "grabbedElements": [element],
            "createdAt": 1
        }])),
    );
    fake.images.insert("grab-thumb_el-hero".to_owned(), Some(solid_image(4, 4)));
    fake.images.insert("user-photo-1".to_owned(), Some(solid_image(4, 4)));
    let mut h = Harness::mount(Bubble { host: fake, show_copy: true }, bubble_view, (900.0, 1200.0), false);
    h.update(|_, _| {});

    assert!(h.by_key("message:m-grabbed-element-chip-el-hero").is_some(), "chip renders");
    let rendered = bubble_text(&h);
    assert!(rendered.contains("<LandingHeroClient />"), "{rendered}");
    assert!(
        !h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains("remove"))),
        "transcript chip is read-only"
    );
    assert!(
        h.by_key("message:m-attachment-grab-thumb_el-hero-preview").is_none(),
        "linked thumbnail does not duplicate as photo card"
    );
    assert!(h.by_key("message:m-attachment-user-photo-1-preview").is_some(), "ordinary user photo stays visible");
}

fn html_artifact_item(media_id: &str, id: &str) -> aiden_feature_transcript::host::HtmlVisualItem {
    aiden_feature_transcript::host::HtmlVisualItem {
        id: id.to_owned(),
        title: "Dependencies".to_owned(),
        media_id: media_id.to_owned(),
        size: 12,
    }
}

fn html_artifact_json(media_id: &str, id: &str) -> Value {
    json!({
        "version": 1,
        "kind": "html",
        "id": id,
        "title": "Dependencies",
        "mimeType": "text/html",
        "size": 12,
        "mediaId": media_id
    })
}

fn count_html_artifact_cards(h: &H, media_id: &str) -> usize {
    let tag = format!("data-html-artifact={media_id}");
    h.elements().into_iter().filter(|e| e.description.as_deref() == Some(tag.as_str())).count()
}

/// ts: HTML artifacts render a sandboxed frame chrome before preview loads
#[test]
fn html_artifacts_render_sandboxed_frame_chrome_before_preview_loads() {
    let msgs = messages(json!([{
        "id": "assistant-html",
        "role": "assistant",
        "content": "",
        "createdAt": 1,
        "htmlArtifacts": [html_artifact_json("media-1", "html-1")]
    }]));
    let h = mount(FakeHost::new("chat-html", msgs));
    assert_eq!(count_html_artifact_cards(&h, "media-1"), 1);
    let txt = all_text(&h);
    assert!(txt.contains("Dependencies"), "{txt}");
    assert!(txt.contains("Loading visualization"), "{txt}");
    assert!(!txt.contains("<iframe") && !txt.contains("allow-same-origin") && !txt.contains("<p>hello"), "{txt}");
}

/// ts: the handoff window keeps exactly one live HTML artifact card
#[test]
fn handoff_window_keeps_exactly_one_live_html_artifact_card() {
    let msgs = messages(json!([{
        "id": "assistant-html",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 1,
        "htmlArtifacts": [html_artifact_json("media-1", "html-1")]
    }]));
    let mut fake = FakeHost::new("chat-html", msgs);
    fake.snapshot.streaming_text = Some("Done.".to_owned());
    fake.snapshot.streaming_html_artifacts = vec![html_artifact_item("media-1", "html-1")];
    let h = mount(fake);
    assert_eq!(count_html_artifact_cards(&h, "media-1"), 1);
}

/// ts: HTML artifact reconciliation keeps one stable transcript key across handoff
#[test]
fn html_artifact_reconciliation_keeps_one_stable_transcript_key_across_handoff() {
    use aiden_feature_transcript::visuals::html_artifact_transcript_plan;

    let live = html_artifact_item("media-1", "html-live");
    let persisted = messages(json!([{
        "id": "assistant-html",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 1,
        "htmlArtifacts": [html_artifact_json("media-1", "html-persisted")]
    }]));

    let live_only = html_artifact_transcript_plan(&[], std::slice::from_ref(&live), true);
    let during_handoff = html_artifact_transcript_plan(&persisted, std::slice::from_ref(&live), true);
    let persisted_only = html_artifact_transcript_plan(&persisted, &[], false);

    assert_eq!(
        [live_only[0].key.as_str(), during_handoff[0].key.as_str(), persisted_only[0].key.as_str()],
        ["html:media-1", "html:media-1", "html:media-1"]
    );
    assert_eq!(during_handoff.len(), 1);
    assert_eq!(during_handoff[0].source, "live");
    assert_eq!(during_handoff[0].artifact.id, "html-live");
    assert_eq!(live_only[0].anchor, "streaming");
    assert_eq!(persisted_only[0].anchor, "message:assistant-html");
}

/// ts: a same-title replace keeps one card and the persisted copy returns after handoff
#[test]
fn same_title_replace_keeps_one_card_and_persisted_copy_returns_after_handoff() {
    let during_msgs = messages(json!([{
        "id": "assistant-html",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 1,
        "htmlArtifacts": [html_artifact_json("media-1", "html-1")]
    }]));
    let mut during = FakeHost::new("chat-html", during_msgs);
    during.snapshot.streaming_text = Some("Done.".to_owned());
    during.snapshot.streaming_html_artifacts = vec![html_artifact_item("media-1", "html-2")];
    let h_during = mount(during);
    assert_eq!(count_html_artifact_cards(&h_during, "media-1"), 1);

    let after_msgs = messages(json!([{
        "id": "assistant-html",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 1,
        "htmlArtifacts": [html_artifact_json("media-1", "html-2")]
    }]));
    let h_after = mount(FakeHost::new("chat-html", after_msgs));
    assert_eq!(count_html_artifact_cards(&h_after, "media-1"), 1);
}

/// ts: a placed HTML artifact renders between the prose around its tool call
#[test]
fn placed_html_artifact_renders_between_prose_around_its_tool_call() {
    let render_step = json!({
        "id": "tool-1",
        "order": 0,
        "kind": "tool",
        "toolCallId": "call-1",
        "toolName": "render_artifact",
        "label": "Render artifact",
        "status": "completed",
        "startedAt": 1,
        "updatedAt": 2,
        "finishedAt": 2,
        "contentOffset": "Before chart.".len()
    });
    let base_msg = |placed: bool| {
        let mut msg = json!({
            "id": "assistant-placed",
            "role": "assistant",
            "content": "Before chart. After chart.",
            "createdAt": 1,
            "timeline": {
                "version": 3,
                "generationId": "generation-1",
                "status": "completed",
                "startedAt": 1,
                "finishedAt": 2,
                "steps": [render_step]
            },
            "htmlArtifacts": [html_artifact_json("media-placed", "html-placed")]
        });
        if placed {
            msg["htmlArtifactPlacements"] = json!([{ "mediaId": "media-placed", "toolCallId": "call-1" }]);
        }
        messages(json!([msg]))
    };

    let h_placed = mount(FakeHost::new("chat-html", base_msg(true)));
    assert_eq!(count_html_artifact_cards(&h_placed, "media-placed"), 1);
    let before_y = top_of(&h_placed, "Before chart.");
    let frame_y = h_placed.by_key("html-artifact-media-placed").expect("placed frame").info.rect[1];
    let after_y = top_of(&h_placed, "After chart.");
    assert!(frame_y > before_y && frame_y < after_y, "before={before_y} frame={frame_y} after={after_y}");

    let h_legacy = mount(FakeHost::new("chat-html", base_msg(false)));
    assert_eq!(count_html_artifact_cards(&h_legacy, "media-placed"), 1);
    let legacy_frame_y = h_legacy.by_key("html-artifact-media-placed").expect("legacy frame").info.rect[1];
    let legacy_after_y = top_of(&h_legacy, "After chart.");
    assert!(legacy_frame_y > legacy_after_y, "frame={legacy_frame_y} after={legacy_after_y}");
}

/// ts: an in-flight render_artifact call stays at its tool row
#[test]
fn in_flight_render_artifact_call_stays_at_its_tool_row() {
    let mut fake = FakeHost::new("chat-html", Vec::new());
    fake.snapshot.streaming_text = Some(String::new());
    fake.snapshot.timeline = Some(timeline(json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "running",
        "startedAt": 1,
        "steps": [{
            "id": "tool-1",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "render_artifact",
            "label": "Render artifact",
            "status": "pending",
            "startedAt": 1,
            "updatedAt": 1
        }]
    })));
    let h = mount(fake);
    assert!(
        h.elements().iter().any(|e| e.label.as_deref() == Some("Preparing Render artifact")
            || e.text.as_deref().is_some_and(|t| t.contains("Render artifact"))),
        "expected pending render_artifact tool row, got: {:?}",
        h.elements().iter().filter_map(|e| e.label.as_deref().or(e.text.as_deref())).collect::<Vec<_>>()
    );
    assert!(
        !h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains("reasoning"))),
        "must not render as a reasoning surface"
    );
}

/// ts: read aloud is a response footer action after copy, never a user or code-copy action
#[test]
fn read_aloud_is_a_response_footer_action_after_copy_never_a_user_or_code_copy_action() {
    use aiden_feature_transcript::host::{ReadAloudPhase, ReadAloudUiState};

    let mut fake = FakeHost::new(
        "chat-1",
        messages(json!([
            { "id": "a1", "role": "assistant", "content": "Answer", "createdAt": 1 }
        ])),
    );
    fake.snapshot.read_aloud = Some(ReadAloudUiState {
        message_id: "a1".into(),
        phase: ReadAloudPhase::Playing,
        omissions: vec!["Code blocks skipped".into()],
        error: None,
    });
    let h = mount(fake);
    let copy_pos =
        h.elements().iter().position(|e| e.label.as_deref() == Some("Copy message")).expect("Copy message button");
    let stop_pos = h
        .elements()
        .iter()
        .position(|e| e.label.as_deref() == Some("Stop reading aloud"))
        .expect("Stop reading aloud button");
    let pause_pos = h
        .elements()
        .iter()
        .position(|e| e.label.as_deref() == Some("Pause reading aloud"))
        .expect("Pause reading aloud button");
    assert!(copy_pos < stop_pos && stop_pos < pause_pos, "Copy, Stop, then Pause");
    assert!(h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Code blocks skipped"))));
    assert!(!h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("1 section skipped"))));

    // Never on a user message.
    let mut user_fake = FakeHost::new(
        "chat-1",
        messages(json!([
            { "id": "u1", "role": "user", "content": "Question", "createdAt": 1 }
        ])),
    );
    user_fake.snapshot.read_aloud = Some(ReadAloudUiState {
        message_id: "u1".into(),
        phase: ReadAloudPhase::Playing,
        omissions: vec!["Code blocks skipped".into()],
        error: None,
    });
    let h_user = mount(user_fake);
    assert!(!h_user.elements().iter().any(|e| e.label.as_deref().is_some_and(|l| l.contains("reading aloud"))));

    // Never on a code-only block without readAloud.
    let code_fake = FakeHost::new(
        "chat-1",
        messages(json!([
            { "id": "a2", "role": "assistant", "content": "```ts\nconst a = 1;\n```", "createdAt": 1 }
        ])),
    );
    let h_code = mount(code_fake);
    assert!(!h_code.elements().iter().any(|e| e.label.as_deref().is_some_and(|l| l.contains("reading aloud"))));
}

/// ts: only the selected latest response tail has a speaker, with or without a timeline
#[test]
fn only_the_selected_latest_response_tail_has_a_speaker_with_or_without_a_timeline() {
    use aiden_feature_transcript::host::{ReadAloudPhase, ReadAloudUiState};

    for with_timeline in [false, true] {
        let mut latest = json!({
            "id": "latest",
            "role": "assistant",
            "content": "Before.After.",
            "createdAt": 3
        });
        if with_timeline {
            latest["timeline"] = json!({
                "version": 3,
                "generationId": "g",
                "status": "completed",
                "startedAt": 1,
                "finishedAt": 3,
                "steps": [{
                    "id": "tool",
                    "order": 0,
                    "kind": "tool",
                    "toolCallId": "call",
                    "toolName": "read_file",
                    "label": "Read file",
                    "status": "completed",
                    "startedAt": 1,
                    "updatedAt": 2,
                    "finishedAt": 2,
                    "contentOffset": 7
                }]
            });
        }
        let mut fake = FakeHost::new(
            "chat-1",
            messages(json!([
                { "id": "old", "role": "assistant", "content": "Historical", "createdAt": 1 },
                { "id": "user", "role": "user", "content": "Question", "createdAt": 2 },
                latest
            ])),
        );
        fake.snapshot.read_aloud = Some(ReadAloudUiState {
            message_id: "latest".into(),
            phase: ReadAloudPhase::Playing,
            omissions: Vec::new(),
            error: None,
        });
        let h = mount(fake);
        let elems = h.elements();
        let stop_buttons: Vec<_> = elems
            .iter()
            .enumerate()
            .filter(|(_, e)| e.role == "button" && e.label.as_deref() == Some("Stop reading aloud"))
            .collect();
        assert_eq!(stop_buttons.len(), 1, "with_timeline={with_timeline}");
        let after_y = top_of(&h, "After.");
        let stop_y = stop_buttons[0].1.rect[1];
        assert!(stop_y >= after_y, "with_timeline={with_timeline} stop_y={stop_y} after_y={after_y}");
    }
}

/// ts: paused speech keeps both Resume and Stop available
#[test]
fn paused_speech_keeps_both_resume_and_stop_available() {
    use aiden_feature_transcript::host::{ReadAloudPhase, ReadAloudUiState};

    let mut fake = FakeHost::new(
        "chat-1",
        messages(json!([
            { "id": "a1", "role": "assistant", "content": "Answer", "createdAt": 1 }
        ])),
    );
    fake.snapshot.read_aloud = Some(ReadAloudUiState {
        message_id: "a1".into(),
        phase: ReadAloudPhase::Paused,
        omissions: Vec::new(),
        error: None,
    });
    let h = mount(fake);
    assert!(h.elements().iter().any(|e| e.label.as_deref() == Some("Resume reading aloud")));
    assert!(h.elements().iter().any(|e| e.label.as_deref() == Some("Stop reading aloud")));
}

/// `ReadAloudButton`'s labels and actions for every phase (not a ported case).
#[test]
fn each_read_aloud_phase_names_and_runs_its_own_action() {
    use aiden_feature_transcript::host::{ReadAloudPhase, ReadAloudUiState};

    let cases = [
        (ReadAloudPhase::NotConfigured, vec![("Set up read aloud", "play:a1")]),
        (ReadAloudPhase::Idle, vec![("Read response aloud", "play:a1")]),
        (ReadAloudPhase::Error, vec![("Retry reading aloud", "play:a1")]),
        (ReadAloudPhase::Busy, vec![("Cancel speech generation", "stop")]),
        (ReadAloudPhase::Playing, vec![("Stop reading aloud", "stop"), ("Pause reading aloud", "pause")]),
        (ReadAloudPhase::Paused, vec![("Resume reading aloud", "resume"), ("Stop reading aloud", "stop")]),
    ];
    for (phase, buttons) in cases {
        let mut fake = FakeHost::new(
            "chat-1",
            messages(json!([{ "id": "a1", "role": "assistant", "content": "Answer", "createdAt": 1 }])),
        );
        fake.snapshot.read_aloud = Some(ReadAloudUiState {
            message_id: "a1".into(),
            phase,
            omissions: Vec::new(),
            error: (phase == ReadAloudPhase::Error).then(|| "Speech failed.".to_owned()),
        });
        let mut h = mount(fake);
        let shown: Vec<(String, String)> = h
            .elements()
            .iter()
            .filter(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.contains("read-aloud")))
            .map(|e| (e.label.clone().unwrap_or_default(), e.key.clone().unwrap_or_default()))
            .collect();
        let labels: Vec<&str> = shown.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, buttons.iter().map(|(label, _)| *label).collect::<Vec<_>>(), "{phase:?}");
        assert_eq!(
            h.elements().iter().any(|e| e.role == "alert" && e.text.as_deref() == Some("Speech failed.")),
            phase == ReadAloudPhase::Error,
            "{phase:?}"
        );
        for ((_, key), (_, action)) in shown.iter().zip(&buttons) {
            assert!(h.click(key), "{phase:?} {key}");
            assert_eq!(h.state().read_aloud_presses.last().map(String::as_str), Some(*action), "{phase:?}");
        }
    }
}
