//! port-of: renderer/components/html-artifact-frame.test.tsx
//!
//! TS renders `HtmlArtifactFrame` under happy-dom with a stand-in guest window per iframe and
//! dispatches `message` events from it. Here the frame is the transcript's presented visual, the
//! IPC is the host's `html_artifact_preview`, the guest window is `set_guest_attached`, and a
//! posted message goes through `html_frame::receive_guest_message`, the one entry the host's
//! guest page reaches. The iframe is the guest surface the view asks the host to draw
//! (`HtmlGuestFrame`, key `html-guest-<owner>`). `performance.now()` is the host clock.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::host::{HtmlVisualDraft, HtmlVisualItem};
use aiden_feature_transcript::html_frame::{
    self, GuestMessageSource, HtmlFrameState, INITIAL_VISUAL_HEIGHT, MAX_CACHED_PREVIEWS,
};
use aiden_genui_core::bridge::{
    GENERATIVE_UI_PROMPT_MESSAGE, GENERATIVE_UI_RESIZE_MESSAGE, GENERATIVE_UI_THEME_MESSAGE, MAX_INLINE_VISUAL_HEIGHT,
};
use serde_json::{Value, json};

use crate::support::{H, all_text, change, count, mount, press, timeline};

fn preview() -> String {
    format!("aiden-genui://preview/{}", "f".repeat(64))
}

/// `artifact(title)`: each call a fresh `html-N` / `media-N`.
fn artifact(n: u32, title: &str) -> HtmlVisualItem {
    HtmlVisualItem { id: format!("html-{n}"), title: title.to_owned(), media_id: format!("media-{n}"), size: 10 }
}

/// A host whose IPC answers `chats:htmlArtifactSrcdoc` with `{ src: PREVIEW }` and that draws
/// guest pages (one stand-in surface per frame, as happy-dom's iframe element).
fn host(chat_id: &str) -> FakeHost {
    let mut host = FakeHost::new(chat_id, vec![]);
    host.html_preview_reply = Some(Ok(Some(preview())));
    host.draws_guest_pages = true;
    host
}

/// A saved reply that presents `visuals` (`htmlArtifacts` + `htmlArtifactPlacements`), each with
/// its `render_artifact` call and layout.
fn reply(visuals: &[(HtmlVisualItem, Option<&str>, bool)]) -> Vec<aiden_protocol::ChatMessage> {
    if visuals.is_empty() {
        return Vec::new();
    }
    let artifacts: Vec<Value> = visuals
        .iter()
        .map(|(v, _, _)| {
            json!({ "version": 1, "kind": "html", "id": v.id, "title": v.title, "mimeType": "text/html",
                    "size": v.size, "mediaId": v.media_id })
        })
        .collect();
    let placements: Vec<Value> = visuals
        .iter()
        .filter(|(_, call, wide)| call.is_some() || *wide)
        .map(|(v, call, wide)| {
            let mut p = json!({ "mediaId": v.media_id, "toolCallId": call.unwrap_or("call-0") });
            if *wide {
                p["layout"] = json!("wide");
            }
            p
        })
        .collect();
    FakeHost::messages(json!([{
        "id": "assistant-1", "role": "assistant", "content": "", "createdAt": 1,
        "htmlArtifacts": artifacts, "htmlArtifactPlacements": placements,
    }]))
}

fn show(host: &mut FakeHost, item: &HtmlVisualItem) {
    host.snapshot.messages = reply(&[(item.clone(), None, false)]);
}

fn show_placed(host: &mut FakeHost, item: &HtmlVisualItem, call: &str) {
    host.snapshot.messages = reply(&[(item.clone(), Some(call), false)]);
}

/// `render(<HtmlArtifactFrame chatId artifact />)`.
fn render(chat_id: &str, item: &HtmlVisualItem) -> H {
    let mut host = host(chat_id);
    show(&mut host, item);
    mount(host)
}

/// `render(...).unmount()`: the visual leaves the transcript.
fn unmount(h: &mut H) {
    change(h, |s| s.snapshot.messages.clear());
}

fn frame<'a>(h: &'a H, item: &HtmlVisualItem) -> &'a HtmlFrameState {
    h.state().ui.html_frames.frames.get(&item.media_id).expect("mounted frame")
}

/// `box().style.height` in points.
fn box_height(h: &H, item: &HtmlVisualItem) -> f32 {
    h.by_key(&format!("html-artifact-{}-frame", item.media_id)).expect("frame box").info.rect[3]
}

/// The iframes in the document: every guest page slot the view draws.
fn iframes(h: &H) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .filter(|k| k.rsplit('/').next().is_some_and(|last| last.starts_with("html-guest-")))
        .collect()
}

/// The last guest frame the view asked the host to draw for `owner`.
fn guest_frame(h: &H, owner: &str) -> Option<html_frame::HtmlGuestFrame> {
    h.state().guest_frames.borrow().iter().rev().find(|f| f.owner == owner).cloned()
}

fn fetches(h: &H) -> usize {
    h.state().html_preview_requests.len()
}

/// `attachGuest(iframe)`: the frame's guest window now exists.
fn attach_guest(h: &mut H, item: &HtmlVisualItem) {
    let media = item.media_id.clone();
    h.update(move |s, _| html_frame::set_guest_attached(s, &media, true));
}

/// `mountedFrame()`: rendered, its preview loaded, and a guest window attached.
fn mounted_frame(n: u32) -> (H, HtmlVisualItem) {
    let item = artifact(n, "Revenue");
    let mut h = render("chat-1", &item);
    assert_eq!(frame(&h, &item).src.as_deref(), Some(preview().as_str()));
    attach_guest(&mut h, &item);
    (h, item)
}

fn guest(item: &HtmlVisualItem) -> GuestMessageSource {
    GuestMessageSource::Guest { media_id: item.media_id.clone() }
}

/// `postFrom(source, data)`.
fn post_from(h: &mut H, source: GuestMessageSource, data: Value) {
    h.update(move |s, _| {
        html_frame::receive_guest_message(s, &source, &data);
        aiden_feature_transcript::sync(s);
    });
}

/// What the guest window was sent (`guest.sent`).
fn sent(h: &H, item: &HtmlVisualItem) -> Vec<Value> {
    h.state().guest_messages.iter().filter(|(m, _)| *m == item.media_id).map(|(_, v)| v.clone()).collect()
}

/// Whether the AccessKit node keyed `key` reports `state` (`aria-modal` is `modal`).
fn a11y_state(h: &H, key: &str, state: &str) -> bool {
    fn walk(v: &Value, key: &str, state: &str) -> Option<bool> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.get("states").and_then(Value::as_array).is_some_and(|s| s.iter().any(|x| x == state)));
        }
        v.get("children").and_then(Value::as_array)?.iter().find_map(|c| walk(c, key, state))
    }
    walk(&h.a11y(), key, state).unwrap_or(false)
}

fn follow_up_groups(h: &H) -> usize {
    crate::support::nodes(h).iter().filter(|(r, n, _)| r == "group" && n.to_lowercase().contains("follow-up")).count()
}

/// ts: a draft visual shows its streaming preview without expand or export actions
#[test]
fn a_draft_visual_shows_its_streaming_preview_without_expand_or_export_actions() {
    let src = format!("aiden-genui://preview/{}", "d".repeat(64));
    let step = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-render", "toolName": "render_artifact",
        "label": "render_artifact", "status": "running", "startedAt": 1, "updatedAt": 1, "contentOffset": 0
    });
    let mut host = host("chat-1");
    host.snapshot.streaming_text = Some("Chart.".to_owned());
    host.snapshot.timeline = Some(timeline(json!({
        "version": 3, "generationId": "generation-1", "status": "running", "startedAt": 1, "steps": [step],
    })));
    host.snapshot.streaming_html_drafts.insert(
        "call-render".to_owned(),
        HtmlVisualDraft { src: src.clone(), title: Some("Revenue".to_owned()), wide: false },
    );
    let h = mount(host);
    let iframe = guest_frame(&h, "draft-call-render").expect("draft iframe");
    assert_eq!(iframe.src, src);
    assert_eq!(iframe.sandbox, "allow-scripts");
    assert!(h.by_key("inline-visual-draft-call-render").is_some());
    let buttons: Vec<String> = crate::support::nodes(&h)
        .into_iter()
        .filter(|(r, n, _)| r == "button" && (n.contains("Expand") || n.contains("Export")))
        .map(|(_, n, _)| n)
        .collect();
    assert!(buttons.is_empty(), "{buttons:?}");
    assert!(all_text(&h).contains("Revenue"));
}

/// ts: inline visual renders without card chrome and keeps an accessible title
#[test]
fn inline_visual_renders_without_card_chrome_and_keeps_an_accessible_title() {
    let item = artifact(1, "Revenue");
    let h = render("c1", &item);
    assert!(h.by_key(&format!("html-artifact-{}", item.media_id)).is_some(), "data-inline-visual=media-N");
    assert_eq!(count(&h, "button", "Expand Revenue"), 1);
    assert_eq!(count(&h, "button", "Export Revenue"), 1);
    // No `<header>`: the title sits in the caption below, not a card header.
    assert_eq!(crate::support::nodes(&h).iter().filter(|(r, _, _)| r == "heading").count(), 0);
}

/// ts: the inline visual is a named figure whose actions sit below the content, never over it
#[test]
fn the_inline_visual_is_a_named_figure_whose_actions_sit_below_the_content_never_over_it() {
    let item = artifact(2, "Revenue");
    let h = render("c1", &item);
    assert_eq!(count(&h, "figure", "Revenue"), 1);
    let frame = h.by_key(&format!("html-artifact-{}-frame", item.media_id)).expect("frame");
    let caption = h.by_key(&format!("html-artifact-{}-caption", item.media_id)).expect("caption");
    // The caption follows the content box in flow instead of overlaying it.
    let [_, fy, _, fh] = frame.info.rect;
    let [_, cy, _, _] = caption.info.rect;
    assert!(cy >= fy + fh, "caption {cy} starts below the frame {fy}+{fh}");
    let expand = h.by_role("button", "Expand Revenue").expect("expand");
    assert!(
        expand.key().contains(&format!("html-artifact-{}-caption", item.media_id)) || {
            let [_, by, _, _] = expand.info.rect;
            by >= cy
        }
    );
}

/// ts: tabbing into the guest is reflected on the visual so a ring can show
#[test]
fn tabbing_into_the_guest_is_reflected_on_the_visual_so_a_ring_can_show() {
    let (mut h, item) = mounted_frame(3);
    assert!(!frame(&h, &item).guest_focused);
    let media = item.media_id.clone();
    h.update(move |s, _| {
        let now = s.now;
        s.ui.html_frames.note_keydown("Tab", now);
        s.ui.html_frames.guest_focus_entered(&media, now);
    });
    assert!(frame(&h, &item).guest_focused);
    h.update(|s, _| s.ui.html_frames.window_focus_returned());
    assert!(!frame(&h, &item).guest_focused);
}

/// ts: clicking into the guest never draws the focus ring
#[test]
fn clicking_into_the_guest_never_draws_the_focus_ring() {
    let (mut h, item) = mounted_frame(4);
    // Typing in the composer earlier is not a Tab into the visual.
    let media = item.media_id.clone();
    h.update(move |s, _| {
        let now = s.now;
        s.ui.html_frames.note_keydown("a", now);
        s.ui.html_frames.guest_focus_entered(&media, now);
    });
    assert!(!frame(&h, &item).guest_focused);
}

/// ts: a Tab long before a click into the guest does not draw the ring
#[test]
fn a_tab_long_before_a_click_into_the_guest_does_not_draw_the_ring() {
    let (mut h, item) = mounted_frame(5);
    h.update(|s, _| {
        s.now = 1_000.0;
        s.ui.html_frames.note_keydown("Tab", 1_000.0);
    });
    let media = item.media_id.clone();
    h.update(move |s, _| {
        s.now += 2_000.0;
        let now = s.now;
        s.ui.html_frames.guest_focus_entered(&media, now);
    });
    assert!(!frame(&h, &item).guest_focused);
}

/// ts: a wide visual is marked so it can span the chat pane
#[test]
fn a_wide_visual_is_marked_so_it_can_span_the_chat_pane() {
    let board = artifact(6, "Board");
    let mut wide_host = host("c1");
    wide_host.snapshot.messages = reply(&[(board.clone(), None, true)]);
    let mut h = mount(wide_host);
    assert_eq!(count(&h, "figure", "Board"), 1);
    assert!(h.by_key(&format!("html-artifact-{}-wide", board.media_id)).is_some(), "data-layout=wide");
    let card = artifact(7, "Card");
    let card_media = card.media_id.clone();
    change(&mut h, move |s| s.snapshot.messages = reply(&[(card, None, false)]));
    assert_eq!(count(&h, "figure", "Card"), 1);
    assert!(h.by_key(&format!("html-artifact-{card_media}")).is_some());
    assert!(h.by_key(&format!("html-artifact-{card_media}-wide")).is_none(), "no data-layout");

    let step = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-board", "toolName": "render_artifact",
        "label": "render_artifact", "status": "running", "startedAt": 1, "updatedAt": 1, "contentOffset": 0
    });
    let mut draft_host = host("c1");
    draft_host.snapshot.streaming_text = Some("Board.".to_owned());
    draft_host.snapshot.timeline = Some(timeline(json!({
        "version": 3, "generationId": "generation-1", "status": "running", "startedAt": 1, "steps": [step],
    })));
    draft_host.snapshot.streaming_html_drafts.insert(
        "call-board".to_owned(),
        HtmlVisualDraft {
            src: format!("aiden-genui://preview/{}", "d".repeat(64)),
            title: Some("Board".to_owned()),
            wide: true,
        },
    );
    let draft = mount(draft_host);
    assert!(draft.by_key("inline-visual-draft-call-board-wide").is_some(), "draft data-layout=wide");
}

/// ts: the preview loads in a unique-origin frame and asks main for the full token kit
#[test]
fn the_preview_loads_in_a_unique_origin_frame_and_asks_main_for_the_full_token_kit() {
    let (h, item) = mounted_frame(8);
    let iframe = guest_frame(&h, &item.media_id).expect("iframe");
    assert_eq!(iframe.sandbox, "allow-scripts");
    assert_eq!(iframe.src, preview());
    // No `srcdoc`: the frame loads its preview URL, never inline markup.
    assert!(iframe.src.starts_with("aiden-genui://preview/"));
    let request = h.state().html_preview_requests.iter().find(|(_, m, _)| *m == item.media_id).expect("request");
    assert!(request.2.get("vars").is_some_and(Value::is_object));
}

/// ts: inline visual height follows its own guest within bounds
#[test]
fn inline_visual_height_follows_its_own_guest_within_bounds() {
    let (mut h, item) = mounted_frame(9);
    post_from(&mut h, guest(&item), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 900 }));
    assert_eq!(box_height(&h, &item), 900.0);
    post_from(&mut h, guest(&item), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 5000 }));
    assert_eq!(box_height(&h, &item), MAX_INLINE_VISUAL_HEIGHT as f32);
    post_from(&mut h, GuestMessageSource::Window, json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 300 }));
    post_from(&mut h, GuestMessageSource::None, json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 300 }));
    assert_eq!(box_height(&h, &item), MAX_INLINE_VISUAL_HEIGHT as f32);
}

/// ts: a frame whose guest window is gone ignores sourceless messages
#[test]
fn a_frame_whose_guest_window_is_gone_ignores_sourceless_messages() {
    let item = artifact(10, "Revenue");
    let mut h = render("chat-1", &item);
    let media = item.media_id.clone();
    h.update(move |s, _| html_frame::set_guest_attached(s, &media, false));
    let before = box_height(&h, &item);
    post_from(&mut h, GuestMessageSource::None, json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 777 }));
    assert_eq!(box_height(&h, &item), before);
}

/// ts: theme update reaches a mounted frame without changing src
#[test]
fn theme_update_reaches_a_mounted_frame_without_changing_src() {
    let (mut h, item) = mounted_frame(11);
    change(&mut h, |s| s.dark = true);
    let theme =
        sent(&h, &item).into_iter().find(|m| m["type"] == GENERATIVE_UI_THEME_MESSAGE).expect("a theme message");
    assert_eq!(theme["colorScheme"], "dark");
    assert!(theme["vars"].is_object());
    assert_eq!(guest_frame(&h, &item.media_id).expect("iframe").src, preview());
}

/// ts: a guest announcing ready receives the current theme before its document finishes loading
#[test]
fn a_guest_announcing_ready_receives_the_current_theme_before_its_document_finishes_loading() {
    let (mut h, item) = mounted_frame(12);
    post_from(&mut h, guest(&item), json!({ "type": "aiden:generative-ui:ready" }));
    let theme = sent(&h, &item).into_iter().find(|m| m["type"] == GENERATIVE_UI_THEME_MESSAGE).expect("theme");
    assert!(theme["vars"].is_object());
}

/// ts: a visual's follow-up waits on an Aiden-drawn confirmation and only its button sends
#[test]
fn a_visual_s_follow_up_waits_on_an_aiden_drawn_confirmation_and_only_its_button_sends() {
    let (mut h, item) = mounted_frame(13);
    post_from(&mut h, GuestMessageSource::Window, json!({ "type": GENERATIVE_UI_PROMPT_MESSAGE, "text": "spoofed" }));
    assert_eq!(follow_up_groups(&h), 0);

    post_from(&mut h, guest(&item), json!({ "type": GENERATIVE_UI_PROMPT_MESSAGE, "text": "Drill into EMEA" }));
    // Nothing reaches the chat on the visual's say-so.
    assert!(h.state().html_visual_prompts.is_empty());
    assert_eq!(follow_up_groups(&h), 1);
    assert!(all_text(&h).contains("Drill into EMEA"));
    press(&mut h, "Send");
    assert_eq!(h.state().html_visual_prompts, vec![("Drill into EMEA".to_owned(), item.media_id.clone())]);
    assert_eq!(follow_up_groups(&h), 0);
}

/// ts: dismissing a visual's follow-up discards it
#[test]
fn dismissing_a_visual_s_follow_up_discards_it() {
    let (mut h, item) = mounted_frame(14);
    post_from(&mut h, guest(&item), json!({ "type": GENERATIVE_UI_PROMPT_MESSAGE, "text": "Delete my files" }));
    press(&mut h, "Dismiss follow-up");
    assert_eq!(follow_up_groups(&h), 0);
    assert!(h.state().html_visual_prompts.is_empty());
}

/// ts: while a reply runs, the confirmation adds the follow-up to the draft instead
#[test]
fn while_a_reply_runs_the_confirmation_adds_the_follow_up_to_the_draft_instead() {
    let item = artifact(15, "Revenue");
    let mut host = host("chat-1");
    show(&mut host, &item);
    host.snapshot.visual_follow_up_busy = true;
    let mut h = mount(host);
    attach_guest(&mut h, &item);
    post_from(&mut h, guest(&item), json!({ "type": GENERATIVE_UI_PROMPT_MESSAGE, "text": "Later" }));
    assert_eq!(follow_up_groups(&h), 1);
    assert_eq!(count(&h, "button", "Send"), 0);
    press(&mut h, "Add to draft");
    assert_eq!(h.state().html_visual_prompts.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), vec!["Later"]);
}

/// ts: Expand promotes the same frame to a modal dialog and Close returns to the inline region
#[test]
fn expand_promotes_the_same_frame_to_a_modal_dialog_and_close_returns_to_the_inline_region() {
    let (mut h, item) = mounted_frame(16);
    let iframe = iframes(&h);
    assert_eq!(iframe.len(), 1);
    press(&mut h, "Expand Revenue");
    assert_eq!(count(&h, "dialog", "Revenue"), 1);
    assert!(a11y_state(&h, &format!("html-artifact-{}-dialog", item.media_id), "modal"), "aria-modal");
    let expanded = iframes(&h);
    assert_eq!(expanded.len(), 1);
    assert!(expanded[0].ends_with(&format!("html-guest-{}", item.media_id)), "the same frame: {expanded:?}");
    press(&mut h, "Close Revenue");
    assert_eq!(count(&h, "dialog", "Revenue"), 0);
    assert_eq!(count(&h, "figure", "Revenue"), 1);
    let back = iframes(&h);
    assert_eq!(back.len(), 1);
    assert!(back[0].ends_with(&format!("html-guest-{}", item.media_id)));
}

/// ts: a presented visual replaces its draft at the draft's height with a ready preview
#[test]
fn a_presented_visual_replaces_its_draft_at_the_draft_s_height_with_a_ready_preview() {
    let visual = artifact(17, "Revenue");
    let src = format!("aiden-genui://preview/{}", "e".repeat(64));
    let mut host = host("chat-1");
    host.ui.html_frames.remember_draft_height("call-7", 333.0);
    host.ui.html_frames.prime_inline_visual_preview("chat-1", &visual.id, &visual.media_id, &src, 0.0);
    show_placed(&mut host, &visual, "call-7");
    let h = mount(host);
    // No loading placeholder and no round trip: the iframe is there on first render.
    assert_eq!(guest_frame(&h, &visual.media_id).expect("iframe").src, src);
    assert_eq!(box_height(&h, &visual), 333.0);
    assert_eq!(fetches(&h), 0);
}

/// ts: a draft's height seeds only the one frame that replaces it
#[test]
fn a_draft_s_height_seeds_only_the_one_frame_that_replaces_it() {
    let first = artifact(18, "Revenue");
    let mut host = host("chat-1");
    host.ui.html_frames.remember_draft_height("call-9", 377.0);
    show_placed(&mut host, &first, "call-9");
    let mut h = mount(host);
    assert_eq!(box_height(&h, &first), 377.0);
    unmount(&mut h);
    // call-N ids repeat across turns; a later, unrelated visual must not inherit it.
    let later = artifact(19, "Revenue");
    let later_item = later.clone();
    change(&mut h, move |s| {
        s.snapshot.chat_id = "chat-2".to_owned();
        s.snapshot.messages = reply(&[(later_item, Some("call-9"), false)]);
    });
    assert_eq!(box_height(&h, &later), INITIAL_VISUAL_HEIGHT);
}

/// ts: a same-title replace navigates the mounted frame to the replacement's preview
#[test]
fn a_same_title_replace_navigates_the_mounted_frame_to_the_replacement_s_preview() {
    let first = artifact(20, "Revenue");
    let v1 = format!("aiden-genui://preview/{}", "1".repeat(64));
    let v2 = format!("aiden-genui://preview/{}", "2".repeat(64));
    let mut host = host("chat-1");
    host.ui.html_frames.prime_inline_visual_preview("chat-1", &first.id, &first.media_id, &v1, 0.0);
    show(&mut host, &first);
    let mut h = mount(host);
    assert_eq!(guest_frame(&h, &first.media_id).expect("iframe").src, v1);
    // Same mediaId, new content hash: main presents the replacement with a ready preview.
    let replaced = HtmlVisualItem { id: format!("{}-v2", first.id), ..first.clone() };
    let (replaced_c, v2_c) = (replaced.clone(), v2.clone());
    change(&mut h, move |s| {
        let now = s.now;
        s.ui.html_frames.prime_inline_visual_preview("chat-1", &replaced_c.id, &replaced_c.media_id, &v2_c, now);
        s.snapshot.messages = reply(&[(replaced_c, None, false)]);
    });
    assert_eq!(guest_frame(&h, &first.media_id).expect("iframe").src, v2);
    assert_eq!(iframes(&h).len(), 1);
}

/// ts: a remount at stream handoff reuses the cached preview and height
#[test]
fn a_remount_at_stream_handoff_reuses_the_cached_preview_and_height() {
    let visual = artifact(21, "Revenue");
    let mut h = render("chat-1", &visual);
    attach_guest(&mut h, &visual);
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 420 }));
    unmount(&mut h);
    let fetches_before = fetches(&h);
    let again = visual.clone();
    change(&mut h, move |s| s.snapshot.messages = reply(&[(again, None, false)]));
    assert_eq!(guest_frame(&h, &visual.media_id).expect("iframe").src, preview());
    assert_eq!(box_height(&h, &visual), 420.0);
    assert_eq!(fetches(&h), fetches_before);
    assert_eq!(count(&h, "figure", &visual.title), 1);
}

/// ts: the preview cache keeps the visuals used most recently and fetches an evicted one again
#[test]
fn the_preview_cache_keeps_the_visuals_used_most_recently_and_fetches_an_evicted_one_again() {
    let reused = artifact(22, "Revenue");
    let unseen = artifact(23, "Revenue");
    let mut host = host("chat-lru");
    host.ui.html_frames.prime_inline_visual_preview("chat-lru", &reused.id, &reused.media_id, &preview(), 0.0);
    host.ui.html_frames.prime_inline_visual_preview("chat-lru", &unseen.id, &unseen.media_id, &preview(), 0.0);
    show(&mut host, &reused);
    let mut h = mount(host);
    unmount(&mut h);
    h.update(|s, _| {
        for index in 0..(MAX_CACHED_PREVIEWS as u32 - 1) {
            let other = artifact(100 + index, "Revenue");
            s.ui.html_frames.prime_inline_visual_preview("chat-lru", &other.id, &other.media_id, &preview(), 0.0);
        }
    });

    let before = fetches(&h);
    let again = reused.clone();
    change(&mut h, move |s| s.snapshot.messages = reply(&[(again, None, false)]));
    unmount(&mut h);
    assert_eq!(fetches(&h), before);
    change(&mut h, move |s| s.snapshot.messages = reply(&[(unseen, None, false)]));
    assert_eq!(fetches(&h), before + 1);
}

/// ts: settled inline visual enables offscreen containment with its measured height and disables it when expanded
#[test]
fn settled_inline_visual_enables_offscreen_containment_with_its_measured_height_and_disables_it_when_expanded() {
    let visual = HtmlVisualItem { title: "Contained".to_owned(), ..artifact(24, "Contained") };
    let mut h = render("chat-1", &visual);
    let expanded = |h: &H| h.state().ui.visual_expanded_html.is_some();
    assert!(!frame(&h, &visual).offscreen_contain(expanded(&h)));

    attach_guest(&mut h, &visual);
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 420 }));

    assert!(frame(&h, &visual).offscreen_contain(expanded(&h)));
    assert_eq!(box_height(&h, &visual), 420.0);
    // `--inline-visual-intrinsic-height`: the measured height the contained box keeps.
    assert_eq!(frame(&h, &visual).height, 420.0);

    // Playwright clicks once the box has finished growing to its new height.
    h.settle();
    press(&mut h, "Expand Contained");
    assert!(!frame(&h, &visual).offscreen_contain(expanded(&h)));
}

/// rust-only: v0.74's `html-artifact-frame.test.tsx:463`, a reloaded visual opens at its last settled height until its guest measures it
#[test]
fn a_reloaded_visual_opens_at_its_last_settled_height_until_its_guest_measures_it() {
    let visual = artifact(25, "Revenue");
    let mut host = host("chat-1");
    host.html_preview_height = Some(640.0);
    show(&mut host, &visual);
    let mut h = mount(host);
    attach_guest(&mut h, &visual);
    assert_eq!(box_height(&h, &visual), 640.0);
    // Already sized, so it may be skipped offscreen at that size from the start.
    assert!(frame(&h, &visual).offscreen_contain(false));
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 300 }));
    assert_eq!(box_height(&h, &visual), 300.0);
}

/// rust-only: v0.74's `html-artifact-frame.test.tsx:478`, a draft's height beats a stored one for the frame that replaces it
#[test]
fn a_draft_s_height_beats_a_stored_one_for_the_frame_that_replaces_it() {
    let visual = artifact(26, "Revenue");
    let mut host = host("chat-1");
    host.html_preview_height = Some(640.0);
    host.ui.html_frames.remember_draft_height("call-stored", 480.0);
    show_placed(&mut host, &visual, "call-stored");
    let h = mount(host);
    assert_eq!(box_height(&h, &visual), 480.0);
}

/// rust-only: v0.74's `html-artifact-frame.test.tsx:492`, a visual's height is kept once it settles, with one write for a burst of resizes
#[test]
fn a_visual_s_height_is_kept_once_it_settles_with_one_write_for_a_burst_of_resizes() {
    let visual = artifact(27, "Revenue");
    let mut h = render("chat-1", &visual);
    attach_guest(&mut h, &visual);
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 200 }));
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 350 }));
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 512.4 }));
    assert!(h.state().remembered_html_heights.is_empty(), "nothing is written while it is still resizing");

    // Advance past VISUAL_HEIGHT_SETTLE_MS (1000 ms).
    change(&mut h, |s| s.now += html_frame::VISUAL_HEIGHT_SETTLE_MS + 10.0);
    assert_eq!(h.state().remembered_html_heights, vec![("chat-1".to_owned(), visual.media_id.clone(), 513)]);

    // Later resizes (a window resize, an animation) write nothing while it stays mounted...
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 900 }));
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 800 }));
    change(&mut h, |s| s.now += html_frame::VISUAL_HEIGHT_SETTLE_MS + 500.0);
    assert_eq!(h.state().remembered_html_heights.len(), 1);

    // ...and only its latest height is kept when it unmounts.
    unmount(&mut h);
    assert_eq!(
        h.state().remembered_html_heights,
        vec![("chat-1".to_owned(), visual.media_id.clone(), 513), ("chat-1".to_owned(), visual.media_id.clone(), 800),]
    );
}

/// rust-only: v0.74's `html-artifact-frame.test.tsx:521`, an unchanged height after the settled write is not written again at unmount
#[test]
fn an_unchanged_height_after_the_settled_write_is_not_written_again_at_unmount() {
    let visual = artifact(28, "Revenue");
    let mut h = render("chat-1", &visual);
    attach_guest(&mut h, &visual);
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 300 }));
    change(&mut h, |s| s.now += html_frame::VISUAL_HEIGHT_SETTLE_MS + 10.0);
    assert_eq!(h.state().remembered_html_heights.len(), 1);
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 300 }));
    unmount(&mut h);
    assert_eq!(h.state().remembered_html_heights.len(), 1);
}

/// rust-only: v0.74's `html-artifact-frame.test.tsx:535`, leaving a visual before it settles keeps its latest height, and a known height is not rewritten
#[test]
fn leaving_a_visual_before_it_settles_keeps_its_latest_height_and_a_known_height_is_not_rewritten() {
    let unchanged = artifact(29, "Revenue");
    let mut host1 = host("chat-1");
    host1.html_preview_height = Some(420.0);
    show(&mut host1, &unchanged);
    let mut h1 = mount(host1);
    attach_guest(&mut h1, &unchanged);
    post_from(&mut h1, guest(&unchanged), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 420 }));
    unmount(&mut h1);
    assert!(h1.state().remembered_html_heights.is_empty());

    let changed = artifact(30, "Revenue");
    let mut host2 = host("chat-1");
    host2.html_preview_height = Some(420.0);
    show(&mut host2, &changed);
    let mut h2 = mount(host2);
    attach_guest(&mut h2, &changed);
    post_from(&mut h2, guest(&changed), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 700 }));
    unmount(&mut h2);
    assert_eq!(h2.state().remembered_html_heights, vec![("chat-1".to_owned(), changed.media_id.clone(), 700)]);
}

#[test]
fn expanded_visual_resize_does_not_overwrite_stored_inline_height() {
    let visual = artifact(31, "Revenue");
    let mut h = render("chat-1", &visual);
    attach_guest(&mut h, &visual);
    h.settle();
    press(&mut h, "Expand Revenue");
    post_from(&mut h, guest(&visual), json!({ "type": GENERATIVE_UI_RESIZE_MESSAGE, "height": 950 }));
    change(&mut h, |s| s.now += html_frame::VISUAL_HEIGHT_SETTLE_MS + 10.0);
    unmount(&mut h);
    assert!(h.state().remembered_html_heights.is_empty());
}
