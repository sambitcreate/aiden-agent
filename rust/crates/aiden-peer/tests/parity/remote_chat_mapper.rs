//! port-of: renderer/lib/hosts/remote-chat-mapper.test.ts

use aiden_json::Value as AValue;
use aiden_peer::hosts::remote_chat_mapper::{
    RemoteMessagesWindow, empty_remote_transcript, map_remote_chat, map_remote_message, map_remote_messages_window,
    merge_newest_window, merge_older_window,
};
use aiden_protocol::{AgentStep, ChatRole};
use serde_json::{Value, json};

fn sample_timeline_json() -> Value {
    json!({
        "version": 3,
        "generationId": "gen-1",
        "status": "completed",
        "startedAt": 1000,
        "finishedAt": 2000,
        "steps": [{
            "id": "tool-1",
            "order": 0,
            "kind": "tool",
            "toolCallId": "call-1",
            "toolName": "read_file",
            "label": "Read file",
            "status": "completed",
            "startedAt": 1000,
            "updatedAt": 2000,
            "finishedAt": 2000,
            "contentOffset": 0,
            "target": "README.md",
        }],
    })
}

fn served_window(messages: &[Value], before: Option<&str>, limit: usize) -> RemoteMessagesWindow {
    let end = match before {
        Some(id) => {
            messages.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(id)).unwrap_or(messages.len())
        }
        None => messages.len(),
    };
    let start = end.saturating_sub(limit);
    let has_older = start > 0;
    let slice: Vec<Value> = messages[start..end].to_vec();
    map_remote_messages_window(&json!({
        "chatId": "chat-1",
        "revision": format!("rev-{}", messages.len()),
        "messages": slice,
        "hasOlder": has_older,
    }))
    .unwrap()
}

fn numbered_wire(count: usize) -> Vec<Value> {
    (0..count)
        .map(|i| {
            let dt = time::OffsetDateTime::from_unix_timestamp_nanos(((1_000 + i as i64) as i128) * 1_000_000).unwrap();
            json!({
                "id": format!("m{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "text": format!("message {i}"),
                "createdAt": dt.format(&time::format_description::well_known::Rfc3339).unwrap(),
            })
        })
        .collect()
}

fn drawn_lines(node: &AValue) -> Vec<String> {
    if node.get("t").and_then(AValue::as_str) == Some("#text") {
        return vec![node.get("s").and_then(AValue::as_str).unwrap_or_default().to_owned()];
    }
    let own: Vec<String> = node
        .get("c")
        .and_then(AValue::as_array)
        .map(|arr| arr.iter().flat_map(drawn_lines).collect())
        .unwrap_or_default();
    if node.get("t").and_then(AValue::as_str) == Some("Text") { vec![own.join("")] } else { own }
}

fn components(node: &AValue) -> Vec<String> {
    let mut out = vec![node.get("t").and_then(AValue::as_str).unwrap_or_default().to_owned()];
    if let Some(arr) = node.get("c").and_then(AValue::as_array) {
        for c in arr {
            out.extend(components(c));
        }
    }
    out
}

/// ts: a host message survives projection and mapping with what the transcript can render
#[test]
fn a_host_message_survives_projection_and_mapping_with_what_the_transcript_can_render() {
    let t1 = "2026-10-01T09:30:00.000Z";
    let t2 = "2026-10-01T09:31:00.000Z";
    let t3 = "2026-10-01T09:32:00.000Z";
    let win = map_remote_messages_window(&json!({
        "chatId": "chat-1",
        "revision": "rev-1",
        "hasOlder": false,
        "messages": [
            {
                "id": "u1",
                "role": "user",
                "text": "Summarise the README",
                "createdAt": t1,
                "attachments": [{ "id": "a1", "name": "notes.txt", "mimeType": "text/plain", "kind": "text", "size": 12 }],
            },
            {
                "id": "a1",
                "role": "assistant",
                "text": "Done",
                "reasoning": "Read it first",
                "createdAt": t2,
                "timeline": sample_timeline_json(),
            },
            {
                "id": "a2",
                "role": "assistant",
                "text": "",
                "createdAt": t3,
                "outcome": { "status": "failed", "category": "rate_limit", "attempts": 3, "retryExhausted": true },
            },
        ],
    }))
    .unwrap();

    assert_eq!(win.chat_id, "chat-1");
    assert!(!win.has_older);
    assert_eq!(win.messages.len(), 3);
    assert_eq!(win.messages[0].id, "u1");
    assert_eq!(win.messages[0].role, ChatRole::User);
    assert_eq!(win.messages[0].content.as_str(), "Summarise the README");
    let chip = &win.messages[0].attachments.as_ref().unwrap()[0];
    assert_eq!(chip.name.as_str(), "notes.txt");
    assert_eq!(chip.size, 12.0);
    assert!(chip.text.is_none());
    assert!(chip.data.is_none());
    assert_eq!(win.messages[1].reasoning.as_deref(), Some("Read it first"));
    assert!(win.messages[1].timeline.is_some());
    assert!(win.messages[1].extra.get("htmlArtifacts").is_none());
    assert!(win.messages[2].provider_failure.is_some() || win.messages[2].extra.get("providerFailure").is_some());
}

/// ts: another computer's native visual shows on this Mac as the text its phones see, where its tool call ran
#[test]
fn another_computers_native_visual_shows_on_this_mac_as_the_text_its_phones_see_where_its_tool_call_ran() {
    let fallback = "By month\nmonth: Jan · revenue: $1,200.00\nmonth: Feb · revenue: $1,500.00\nShip";
    let msg = map_remote_message(&json!({
        "id": "a1",
        "role": "assistant",
        "text": "Here it is.",
        "createdAt": "2026-10-01T00:00:00.000Z",
        "timeline": sample_timeline_json(),
        "visuals": [{
            "id": "ui-1",
            "kind": "ui",
            "toolCallId": "call-1",
            "title": "Revenue",
            "fallbackText": fallback,
            "layout": "wide",
        }],
    }))
    .unwrap();
    let visuals = msg.extra.get("uiVisuals").and_then(AValue::as_array).unwrap();
    assert_eq!(visuals.len(), 1);
    let v = &visuals[0];
    assert_eq!(v.get("id").and_then(AValue::as_str), Some("ui-1"));
    assert_eq!(v.get("title").and_then(AValue::as_str), Some("Revenue"));
    assert_eq!(v.get("toolCallId").and_then(AValue::as_str), Some("call-1"));
    assert_eq!(v.get("layout").and_then(AValue::as_str), Some("wide"));
    let lines = drawn_lines(v.get("tree").unwrap());
    assert!(lines.contains(&"month: Jan · revenue: $1,200.00".to_owned()));
    let mut comps = components(v.get("tree").unwrap());
    comps.sort();
    comps.dedup();
    assert_eq!(comps, vec!["#text", "Text", "Visual"]);
    assert!(v.get("dataJson").is_none());
    assert!(v.get("state").is_none());
}

/// ts: remote visual text is drawn as words, never as markup, and an HTML, empty or pictured visual adds no text visual
#[test]
fn remote_visual_text_is_drawn_as_words_never_as_markup_and_an_html_empty_or_pictured_visual_adds_no_text_visual() {
    let visuals = json!([
        { "id": "ui-markup", "kind": "ui", "title": "Odd", "fallbackText": "<Button label=\"Go\" onClick={send(\"rm\")} />\n**bold** [link](https://example.com)" },
        { "id": "ui-empty", "kind": "ui", "title": "Empty", "fallbackText": "   " },
        { "id": "html-1", "kind": "html", "title": "Chart", "fallbackText": "ignored" },
        { "id": "ui-markup", "kind": "ui", "title": "Duplicate", "fallbackText": "again" },
        { "id": "ui-bad id!", "kind": "ui", "title": "Bad", "fallbackText": "text" },
        { "id": "ui-pictured", "kind": "ui", "title": "Pictured", "fallbackText": "text", "snapshotAttachmentId": "visual-snapshot_abc" },
    ]);
    let msg = map_remote_message(&json!({ "id": "a1", "role": "assistant", "text": "Done", "createdAt": "2026-10-01T00:00:00.000Z", "visuals": visuals.clone() })).unwrap();
    let mapped = msg.extra.get("uiVisuals").and_then(AValue::as_array).unwrap();
    let ids: Vec<_> = mapped.iter().filter_map(|v| v.get("id").and_then(AValue::as_str)).collect();
    assert_eq!(ids, vec!["ui-markup"]);
    assert_eq!(
        drawn_lines(mapped[0].get("tree").unwrap()),
        vec!["<Button label=\"Go\" onClick={send(\"rm\")} />", "**bold** [link](https://example.com)"]
    );
    let user_msg = map_remote_message(&json!({ "id": "u1", "role": "user", "text": "Hi", "createdAt": "2026-10-01T00:00:00.000Z", "visuals": visuals })).unwrap();
    assert!(user_msg.extra.get("uiVisuals").is_none());

    let many = (0..1_500).map(|i| (i % 10).to_string()).collect::<Vec<_>>().join("\n");
    let long_msg = map_remote_message(&json!({
        "id": "a2",
        "role": "assistant",
        "text": "",
        "createdAt": "2026-10-01T00:00:00.000Z",
        "visuals": [{ "id": "ui-long", "kind": "ui", "title": "Long", "fallbackText": many }],
    }))
    .unwrap();
    let long_v = &long_msg.extra.get("uiVisuals").unwrap().as_array().unwrap()[0];
    assert!(components(long_v.get("tree").unwrap()).len() <= 2_000);
    assert_eq!(drawn_lines(long_v.get("tree").unwrap()).join(" ").split(' ').count(), 1_500);
}

/// ts: a remote visual's long or odd title and its hidden characters never cost the visual or split a character
#[test]
fn a_remote_visuals_long_or_odd_title_and_its_hidden_characters_never_cost_the_visual_or_split_a_character() {
    let map_one = |title: Value, fallback_text: &str| {
        map_remote_message(&json!({
            "id": "a1",
            "role": "assistant",
            "text": "",
            "createdAt": "2026-10-01T00:00:00.000Z",
            "visuals": [{ "id": "ui-1", "kind": "ui", "title": title, "fallbackText": fallback_text }],
        }))
        .and_then(|m| m.extra.get("uiVisuals").and_then(AValue::as_array).and_then(|a| a.first().cloned()))
    };

    let long_title = format!("{}{}", "a".repeat(119), "\u{1f600}".repeat(10));
    let long = map_one(Value::String(long_title), "Body").unwrap();
    let title = long.get("title").and_then(AValue::as_str).unwrap();
    assert!(title.encode_utf16().count() <= 120);
    assert!(title.ends_with('…'));

    assert_eq!(
        map_one(Value::String("\u{202e}\u{0007}\t".into()), "Body").unwrap().get("title").and_then(AValue::as_str),
        Some("Visual")
    );
    assert_eq!(map_one(json!(42), "Body").unwrap().get("title").and_then(AValue::as_str), Some("Visual"));
    assert_eq!(
        map_one(Value::String("Q3\trevenue\u{202e} \u{0085}report".into()), "Body")
            .unwrap()
            .get("title")
            .and_then(AValue::as_str),
        Some("Q3 revenue report")
    );

    let odd = map_one(
        Value::String("Odd".into()),
        "safe\u{202e}exe.txt\nbell\u{0007} here\u{009b}\r\nname\tvalue\u{2066}x\u{2069}",
    )
    .unwrap();
    assert_eq!(drawn_lines(odd.get("tree").unwrap()), vec!["safeexe.txt", "bell here", "name\tvaluex"]);

    let capped = map_one(Value::String("Capped".into()), &format!("{}\u{1f600}tail", "b".repeat(3_999))).unwrap();
    assert_eq!(capped.get("fallbackText").and_then(AValue::as_str), Some("b".repeat(3_999).as_str()));

    let hidden_title = format!("{}\u{1f600} Report", "\u{202e}".repeat(3_999));
    assert_eq!(
        map_one(Value::String(hidden_title), "Body").unwrap().get("title").and_then(AValue::as_str),
        Some("\u{1f600} Report")
    );

    let padded = map_one(Value::String("Padded".into()), &format!("{}visible", "\u{200b}".repeat(4_000))).unwrap();
    assert_eq!(drawn_lines(padded.get("tree").unwrap()), vec!["visible"]);
    // However long the hidden run, and however it lines up with the emoji after it, nothing visible is lost or split.
    let long_hidden = format!("{}Long {}title", "\u{200b}".repeat(50_000), " \u{200b}".repeat(5_000));
    assert_eq!(
        map_one(Value::String(long_hidden), "Body").unwrap().get("title").and_then(AValue::as_str),
        Some("Long title")
    );
    for lead in 1_015..=1_030 {
        let emoji = map_one(
            Value::String(format!("{}{}", "\u{200b}".repeat(lead), "\u{1f600}".repeat(70))),
            &format!("{}{}", "\u{feff}".repeat(lead * 10), "\u{1f600}".repeat(2_100)),
        )
        .unwrap();
        assert_eq!(
            emoji.get("title").and_then(AValue::as_str),
            Some(format!("{}\u{2026}", "\u{1f600}".repeat(59)).as_str()),
            "lead {lead}"
        );
        assert_eq!(
            emoji.get("fallbackText").and_then(AValue::as_str),
            Some("\u{1f600}".repeat(2_000).as_str()),
            "lead {lead}"
        );
    }

    assert_eq!(
        map_one(Value::String("Q3\u{200b} rev\u{feff}enue\u{2060}\u{2028}report".into()), "Body")
            .unwrap()
            .get("title")
            .and_then(AValue::as_str),
        Some("Q3 revenue report")
    );
    // The lone half of a pair comes off the wire as a `\ud800` escape (JSON.parse keeps it); the
    // host reader's conversion drops it as TS draws it as nothing.
    let wire = aiden_json::parse(
        r#"{"id":"a1","role":"assistant","text":"","createdAt":"2026-10-01T00:00:00.000Z","visuals":[{"id":"ui-1","kind":"ui","title":"Hidden","fallbackText":"pay\u200broll\u2062\ufff9note\ufffb\u2029end\ud800\n\ud83d\udc69\u200d\ud83d\udcbb team"}]}"#,
    )
    .unwrap();
    let hidden = map_remote_message(&aiden_peer::hosts::remote_host_adapter::aiden_to_serde(&wire))
        .and_then(|m| m.extra.get("uiVisuals").and_then(AValue::as_array).and_then(|a| a.first().cloned()))
        .unwrap();
    assert_eq!(drawn_lines(hidden.get("tree").unwrap()), vec!["payrollnote end", "\u{1f469}\u{200d}\u{1f4bb} team"]);
}

/// ts: rows the transcript cannot render are skipped and malformed pages are rejected
#[test]
fn rows_the_transcript_cannot_render_are_skipped_and_malformed_pages_are_rejected() {
    assert!(
        map_remote_message(&json!({ "id": "x", "role": "system", "text": "hi", "createdAt": "2026-10-01T00:00:00Z" }))
            .is_none()
    );
    assert!(
        map_remote_message(&json!({ "id": "x", "role": "user", "text": "hi", "createdAt": "not a date" })).is_none()
    );
    assert!(map_remote_message(&Value::Null).is_none());

    let msg = map_remote_message(&json!({
        "id": "x",
        "role": "assistant",
        "text": "",
        "createdAt": "2026-10-01T00:00:00Z",
        "outcome": { "status": "failed", "category": "made_up", "attempts": 1, "retryExhausted": false },
    }))
    .unwrap();
    assert!(msg.extra.get("providerFailure").is_none());
    let err = map_remote_messages_window(&json!({ "chatId": "c", "messages": [] })).unwrap_err();
    assert!(err.contains("unreadable"));
}

/// ts: host image placements survive mapping without admitting malformed or non-image placements
#[test]
fn host_image_placements_survive_mapping_without_admitting_malformed_or_non_image_placements() {
    let attachment =
        json!({ "id": "photo", "name": "Photo.png", "kind": "image", "mimeType": "image/png", "size": 10 });
    let msg = map_remote_message(&json!({
        "id": "reply",
        "role": "assistant",
        "text": "Explanation after the image.",
        "createdAt": "2026-11-02T00:00:00Z",
        "attachments": [{ "id": "photo", "name": "Photo.png", "kind": "image", "mimeType": "image/png", "size": 10, "toolCallId": "call-1" }],
    }))
    .unwrap();
    assert_eq!(msg.extra["imagePlacements"], aiden_json::json!([{ "attachmentId": "photo", "toolCallId": "call-1" }]));
    assert!(msg.attachments.as_ref().unwrap()[0].data.is_none());

    for bad_id in [
        Value::Null,
        json!(1),
        json!("call-0"),
        json!("call-01"),
        json!("call-1/other"),
        Value::String(format!("call-{}", "1".repeat(130))),
    ] {
        let mut att = attachment.clone();
        att.as_object_mut().unwrap().insert("toolCallId".to_owned(), bad_id);
        let m = map_remote_message(&json!({ "id": "reply", "role": "assistant", "text": "Reply", "createdAt": "2026-11-02T00:00:00Z", "attachments": [att] })).unwrap();
        assert_eq!(m.attachments.as_ref().unwrap().len(), 1);
        assert!(m.extra.get("imagePlacements").is_none());
    }
    let user_m = map_remote_message(&json!({
        "id": "reply",
        "role": "user",
        "text": "Reply",
        "createdAt": "2026-11-02T00:00:00Z",
        "attachments": [{ "id": "photo", "name": "Photo.png", "kind": "image", "mimeType": "image/png", "size": 10, "toolCallId": "call-1" }],
    }))
    .unwrap();
    assert!(user_m.extra.get("imagePlacements").is_none());
    let text_m = map_remote_message(&json!({
        "id": "reply",
        "role": "assistant",
        "text": "Reply",
        "createdAt": "2026-11-02T00:00:00Z",
        "attachments": [{ "id": "photo", "name": "Photo.txt", "kind": "text", "mimeType": "text/plain", "size": 10, "toolCallId": "call-1" }],
    }))
    .unwrap();
    assert!(text_m.extra.get("imagePlacements").is_none());
}

/// ts: another Mac's voice message keeps its By voice label; other values and roles do not
#[test]
fn another_macs_voice_message_keeps_its_by_voice_label_other_values_and_roles_do_not() {
    let voice = map_remote_message(&json!({ "id": "voice", "role": "user", "text": "Check.", "inputSource": "voice", "createdAt": "2026-11-06T00:00:00Z" })).unwrap();
    assert_eq!(voice.extra.get("inputSource").and_then(AValue::as_str), Some("voice"));
    let typed = map_remote_message(
        &json!({ "id": "typed", "role": "user", "text": "Thanks.", "createdAt": "2026-11-06T00:00:00Z" }),
    )
    .unwrap();
    assert!(typed.extra.get("inputSource").is_none());
    let dict = map_remote_message(&json!({ "id": "m", "role": "user", "text": "Hi", "inputSource": "dictation", "createdAt": "2026-11-06T00:00:00Z" })).unwrap();
    assert!(dict.extra.get("inputSource").is_none());
    let asst = map_remote_message(&json!({ "id": "m", "role": "assistant", "text": "Hi", "inputSource": "voice", "createdAt": "2026-11-06T00:00:00Z" })).unwrap();
    assert!(asst.extra.get("inputSource").is_none());
}

/// ts: a summary row or chat projection maps to a chat with no transcript of its own
#[test]
fn a_summary_row_or_chat_projection_maps_to_a_chat_with_no_transcript_of_its_own() {
    let chat = map_remote_chat(&json!({
        "id": "chat-9",
        "workspaceId": "ws-1",
        "title": "  ",
        "createdAt": "2026-10-01T00:00:00.000Z",
        "updatedAt": "2026-10-02T00:00:00.000Z",
        "messages": [{ "id": "m", "role": "user", "text": "ignored", "createdAt": "2026-10-01T00:00:00.000Z" }],
    }))
    .unwrap();
    assert_eq!(chat.title, "Remote chat");
    assert_eq!(chat.workspace_id.as_deref(), Some("ws-1"));
    assert!(chat.updated_at > chat.created_at);
    assert!(map_remote_chat(&json!({ "title": "no id" })).is_none());
}

/// ts: a large chat is read newest first and paged back to the beginning without gaps
#[test]
fn a_large_chat_is_read_newest_first_and_paged_back_to_the_beginning_without_gaps() {
    let all = numbered_wire(130);
    let mut t = merge_newest_window(&empty_remote_transcript("chat-1"), served_window(&all, None, 50));
    assert_eq!(t.messages.len(), 50);
    assert_eq!(t.messages.last().map(|m| m.id.as_str()), Some("m129"));
    assert!(t.has_older);
    while t.has_older {
        let before = t.messages[0].id.clone();
        t = merge_older_window(&t, served_window(&all, Some(&before), 50));
    }
    let got: Vec<&str> = t.messages.iter().map(|m| m.id.as_str()).collect();
    let expected: Vec<String> = (0..130).map(|i| format!("m{i}")).collect();
    assert_eq!(got, expected.iter().map(String::as_str).collect::<Vec<_>>());
}

/// ts: refreshing the newest window keeps older pages it still overlaps
#[test]
fn refreshing_the_newest_window_keeps_older_pages_it_still_overlaps() {
    let all = numbered_wire(80);
    let mut t = merge_newest_window(&empty_remote_transcript("chat-1"), served_window(&all, None, 50));
    let before = t.messages[0].id.clone();
    t = merge_older_window(&t, served_window(&all, Some(&before), 50));
    assert_eq!(t.messages.len(), 80);

    let grown = numbered_wire(82);
    t = merge_newest_window(&t, served_window(&grown, None, 50));
    assert_eq!(t.messages.len(), 82);
    assert_eq!(t.messages.last().map(|m| m.id.as_str()), Some("m81"));
    assert!(!t.has_older);
}

/// ts: a newest window that no longer overlaps replaces the transcript
#[test]
fn a_newest_window_that_no_longer_overlaps_replaces_the_transcript() {
    let all = numbered_wire(60);
    let mut t = merge_newest_window(&empty_remote_transcript("chat-1"), served_window(&all, None, 10));
    let rewritten: Vec<Value> = numbered_wire(5)
        .into_iter()
        .map(|mut v| {
            let id = format!("r{}", v["id"].as_str().unwrap());
            v.as_object_mut().unwrap().insert("id".to_owned(), Value::String(id));
            v
        })
        .collect();
    t = merge_newest_window(&t, served_window(&rewritten, None, 10));
    let ids: Vec<_> = t.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["rm0", "rm1", "rm2", "rm3", "rm4"]);
    assert!(!t.has_older);

    t = merge_newest_window(&t, served_window(&[], None, 10));
    assert!(t.messages.is_empty());
}

/// ts: another computer's browser recording shows as its activity line without a card this Mac cannot play
#[test]
fn another_computers_browser_recording_shows_as_its_activity_line_without_a_card_this_mac_cannot_play() {
    let stop = json!({
        "id": "tool-2",
        "order": 0,
        "kind": "tool",
        "toolCallId": "call-2",
        "toolName": "browser_recording_stop",
        "label": "Stop browser recording",
        "status": "completed",
        "startedAt": 1500,
        "updatedAt": 1600,
        "finishedAt": 1600,
        "contentOffset": 0,
        "recording": {
            "id": "recording-0f1e2d3c-4b5a-4678-9abc-def012345678",
            "mimeType": "video/mp4",
            "durationMs": 12400,
            "sizeBytes": 1048576,
        },
    });
    let mut tl = sample_timeline_json();
    tl["steps"] = json!([stop]);
    let msg = map_remote_message(&json!({
        "id": "m-rec",
        "role": "assistant",
        "text": "Recorded it.",
        "createdAt": "2026-10-27T10:00:00.000Z",
        "timeline": tl,
    }))
    .unwrap();
    match &msg.timeline.unwrap().steps[0] {
        AgentStep::Tool(step) => {
            assert_eq!(step.tool_name, "browser_recording_stop");
            assert!(step.extra.get("recording").is_none());
        }
        other => panic!("expected tool step, got {other:?}"),
    }
}

/// ts: the host can remove the cached prefix or reveal earlier pages at the same anchor
#[test]
fn the_host_can_remove_the_cached_prefix_or_reveal_earlier_pages_at_the_same_anchor() {
    let all = numbered_wire(5);
    let cached = merge_newest_window(&empty_remote_transcript("chat-1"), served_window(&all, None, 10));
    let shortened = merge_newest_window(&cached, served_window(&all[2..], None, 10));
    let ids: Vec<_> = shortened.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["m2", "m3", "m4"]);
    let restored = merge_newest_window(&shortened, served_window(&all, None, 3));
    assert!(restored.has_older);
}
