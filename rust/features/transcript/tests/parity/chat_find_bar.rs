//! port-of: renderer/components/chat-find-bar.test.tsx

use aiden_feature_transcript::chat_find_bar::{
    CHAT_FIND_BAR_KEY, CHAT_FIND_CLOSE_KEY, CHAT_FIND_INPUT_KEY, CHAT_FIND_NEXT_KEY, CHAT_FIND_STATUS_KEY,
};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::list::EMPTY_STATE_SLOT_KEY;
use aiden_feature_transcript::{InterruptedReply, sync, view};
use aiden_rune_test::Harness;
use aiden_transcript_core::chat_find::{CHAT_FIND_MATCH_LIMIT, chat_find_status, find_text_matches};
use rune::{Key, Mods, col, el, text};
use serde_json::json;

fn conversation_host() -> FakeHost {
    let mut host = FakeHost::new(
        "chat-a",
        FakeHost::messages(json!([
            { "id": "m1", "role": "assistant", "content": "The release ships on Friday.", "createdAt": 1 },
            { "id": "m2", "role": "assistant", "content": "Friday works, but **release** notes come first.", "createdAt": 2 }
        ])),
    );
    host.reduced = true;
    sync(&mut host);
    host
}

fn mount(host: FakeHost) -> Harness<FakeHost> {
    let mut h = Harness::mount(host, |s, cx| view(s, cx), (800.0, 600.0), true);
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    h
}

fn mount_conversation() -> Harness<FakeHost> {
    mount(conversation_host())
}

fn status_text(h: &Harness<FakeHost>) -> String {
    h.by_key(CHAT_FIND_STATUS_KEY).and_then(|e| e.info.text).unwrap_or_default()
}

fn press_key(h: &mut Harness<FakeHost>, key: Key, mods: Mods) {
    h.rt.key(rune::KeyEvent { key, mods });
    h.settle();
}

fn set_query(h: &mut Harness<FakeHost>, query: &str) {
    h.focus(CHAT_FIND_INPUT_KEY);
    h.rt.key(rune::KeyEvent { key: Key::Command('a'), mods: Mods { cmd: true, ..Mods::default() } });
    h.rt.key(rune::KeyEvent { key: Key::Backspace, mods: Mods::default() });
    h.type_text(query);
    h.settle();
}

/// A conversation whose bubbles match "release" three times, plus text React's
/// `findChatMatches` also walks: the skill chip's name (its spans are not `aria-hidden`) and the
/// turn footer's `sr-only` "Response details: …" copy. The footer's visible items are
/// `aria-hidden` and are not searched; see [`live_reasoning_host`] for the reasoning line and
/// the shimmer's duplicate copy.
fn hidden_text_host() -> FakeHost {
    let mut host = FakeHost::new(
        "chat-a",
        FakeHost::messages(json!([
            { "id": "m1", "role": "user", "content": "Hello there", "createdAt": 1,
              "skill": { "version": 1, "name": "release-notes", "source": "workspace" } },
            { "id": "m2", "role": "assistant", "content": "Release notes", "createdAt": 2,
              "model": "release-model",
              "turnStats": { "version": 1, "startedAt": 10000, "finishedAt": 11200,
                "usage": { "input": 1200, "output": 830, "cacheRead": 0, "cacheWrite": 0, "total": 2030, "requests": 1 } } },
            { "id": "m3", "role": "assistant", "content": "pre-RELEASE build, release day", "createdAt": 3 }
        ])),
    );
    host.reduced = true;
    sync(&mut host);
    host
}

/// `MessageList`'s tail inside the searched content: the interrupted-reply callout and the
/// generation failure follow the last row.
fn tail_slots_host() -> FakeHost {
    let mut host = FakeHost::new(
        "chat-a",
        FakeHost::messages(json!([{ "id": "m1", "role": "user", "content": "Ship the release", "createdAt": 1 }])),
    );
    host.snapshot.interrupted =
        Some(InterruptedReply { busy: false, approval_summaries: vec!["Release the build".to_owned()] });
    host.snapshot.error = Some("The release provider is unavailable.".to_owned());
    host.reduced = true;
    sync(&mut host);
    host
}

/// A live reply that is still thinking: its rolling reasoning line and the shimmer's duplicate
/// copy are on screen but hidden from assistive tech.
fn live_reasoning_host() -> FakeHost {
    let mut host = FakeHost::new(
        "chat-a",
        FakeHost::messages(json!([{ "id": "m1", "role": "user", "content": "Hello there", "createdAt": 1 }])),
    );
    host.snapshot.streaming_reasoning = Some("Release-check the build.\n".to_owned());
    host.reduced = true;
    sync(&mut host);
    host
}

/// ts: matches ignore case and skip text a reader can't see
#[test]
fn matches_ignore_case_and_skip_text_a_reader_cant_see() {
    let combined = "Release notes | pre-RELEASE build, release day";
    let matched: Vec<&str> =
        find_text_matches(combined, "release", CHAT_FIND_MATCH_LIMIT).into_iter().map(|r| &combined[r]).collect();
    assert_eq!(matched, vec!["Release", "RELEASE", "release"]);
    assert_eq!(find_text_matches(combined, "   ", CHAT_FIND_MATCH_LIMIT).len(), 0, "spaces alone find nothing");

    // Lowercasing İ adds a combining dot; matches still cover the original text.
    let dotted = "İx and İ";
    let x_matches: Vec<&str> =
        find_text_matches(dotted, "x", CHAT_FIND_MATCH_LIMIT).into_iter().map(|r| &dotted[r]).collect();
    assert_eq!(x_matches, vec!["x"]);
    let i_matches: Vec<&str> =
        find_text_matches(dotted, "İ", CHAT_FIND_MATCH_LIMIT).into_iter().map(|r| &dotted[r]).collect();
    assert_eq!(i_matches, vec!["İ", "İ"]);

    // A capital sigma lowercases by context (ς at a word's end), so the same word
    // must still match in a node with other text, whichever sigma is typed.
    let greek = "İ ΟΣ";
    let upper: Vec<&str> =
        find_text_matches(greek, "ΟΣ", CHAT_FIND_MATCH_LIMIT).into_iter().map(|r| &greek[r]).collect();
    assert_eq!(upper, vec!["ΟΣ"]);
    let lower: Vec<&str> =
        find_text_matches(greek, "ος", CHAT_FIND_MATCH_LIMIT).into_iter().map(|r| &greek[r]).collect();
    assert_eq!(lower, vec!["ΟΣ"]);

    assert_eq!(find_text_matches(combined, "release", 2).len(), 2, "stops at the limit");

    // In the transcript, Find counts exactly the text React's walker accepts: everything
    // except `[hidden]` / `[aria-hidden='true']` text. The bubbles show "Release", "RELEASE"
    // and "release"; the skill chip's name and the footer's `sr-only` details are searched too,
    // while the footer's own (`aria-hidden`) model text is not.
    let mut h = mount(hidden_text_host());
    let shown: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "release-notes"), "the skill chip is on screen: {shown:?}");
    assert!(shown.iter().any(|t| t == "release-model"), "the turn footer is on screen: {shown:?}");
    set_query(&mut h, "release");
    assert_eq!(status_text(&h), "1 of 5");
    for expected in ["2 of 5", "3 of 5", "4 of 5", "5 of 5"] {
        press_key(&mut h, Key::Enter, Mods::default());
        assert_eq!(status_text(&h), expected);
    }
    press_key(&mut h, Key::Enter, Mods::default());
    assert_eq!(status_text(&h), "1 of 5", "wraps around");
    // React's reading order: the chip above the prompt, "Release" then the footer's details in
    // the first reply, "RELEASE" and "release" in the second.
    let rows: Vec<(String, usize, usize)> =
        h.state().ui.find.rows.iter().map(|r| (r.row_key.clone(), r.start, r.count)).collect();
    assert_eq!(
        rows,
        vec![("message:m1".to_owned(), 0, 1), ("reply:m1".to_owned(), 1, 2), ("reply:m2".to_owned(), 3, 2)]
    );

    set_query(&mut h, "release-notes");
    assert_eq!(status_text(&h), "1 of 1", "the skill chip's name is searched");
    set_query(&mut h, "workspace");
    assert_eq!(status_text(&h), "1 of 1", "the skill chip's source is searched");
    set_query(&mut h, "release-model");
    assert_eq!(status_text(&h), "1 of 1", "only the footer's sr-only details count, not its aria-hidden model text");
    set_query(&mut h, "response details");
    assert_eq!(status_text(&h), "1 of 1", "the footer's sr-only copy is searched");

    // The callouts after the last row are searched in order, Resume included.
    let mut h = mount(tail_slots_host());
    set_query(&mut h, "release");
    assert_eq!(status_text(&h), "1 of 3");
    let rows: Vec<(String, usize, usize)> =
        h.state().ui.find.rows.iter().map(|r| (r.row_key.clone(), r.start, r.count)).collect();
    assert_eq!(
        rows,
        vec![
            ("message:m1".to_owned(), 0, 1),
            ("interrupted-reply".to_owned(), 1, 1),
            ("generation-error".to_owned(), 2, 1)
        ]
    );
    set_query(&mut h, "resume");
    assert_eq!(status_text(&h), "1 of 1", "the callout's Resume button is searched");

    // The rolling reasoning line is `aria-hidden` in React; the shimmer's second copy exists
    // only in Rune's paint, so its label counts once.
    let mut h = mount(live_reasoning_host());
    let shown: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Release-check the build."), "the rolling line is on screen: {shown:?}");
    assert_eq!(
        shown.iter().filter(|t| t.as_str() == "Thinking").count(),
        2,
        "the shimmer draws its duplicate copy on screen: {shown:?}"
    );
    set_query(&mut h, "thinking");
    assert_eq!(status_text(&h), "1 of 1", "the shimmer's duplicate copy is counted once");
    set_query(&mut h, "release-check");
    assert_eq!(status_text(&h), "No matches", "the rolling reasoning line is hidden from find");
}

/// ts: the count reads plainly, and says when it stopped counting
#[test]
fn the_count_reads_plainly_and_says_when_it_stopped_counting() {
    assert_eq!(chat_find_status(0, 0, CHAT_FIND_MATCH_LIMIT), "No matches");
    assert_eq!(chat_find_status(12, 2, CHAT_FIND_MATCH_LIMIT), "3 of 12");
    assert_eq!(chat_find_status(1000, 0, 1000), "1 of 1,000+");
}

/// ts: ⌘F's bar takes focus, counts matches in the conversation, and ↩ / ⇧↩ step through them
#[test]
fn cmd_f_bar_takes_focus_counts_matches_and_steps_through_them() {
    let mut h = mount_conversation();
    assert_eq!(h.focused().as_deref(), Some(CHAT_FIND_INPUT_KEY));

    set_query(&mut h, "release");
    assert_eq!(status_text(&h), "1 of 2");

    press_key(&mut h, Key::Enter, Mods::default());
    assert_eq!(status_text(&h), "2 of 2");

    press_key(&mut h, Key::Enter, Mods::default());
    assert_eq!(status_text(&h), "1 of 2", "wraps around");

    press_key(&mut h, Key::Enter, Mods { shift: true, ..Mods::default() });
    assert_eq!(status_text(&h), "2 of 2");

    h.click(CHAT_FIND_NEXT_KEY);
    h.settle();
    assert_eq!(status_text(&h), "1 of 2");

    set_query(&mut h, "tuesday");
    assert_eq!(status_text(&h), "No matches");
    let tree = h.tree();
    let next_btn = tree
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["role"] == "button" && n["name"] == "Next match")
        .expect("Next match button");
    assert!(
        next_btn["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "disabled")),
        "Next match is disabled when there are no matches"
    );
}

/// ts: a reply that arrives while the bar is open is counted too
#[test]
fn a_reply_that_arrives_while_the_bar_is_open_is_counted_too() {
    let mut h = mount_conversation();
    set_query(&mut h, "friday");
    assert_eq!(status_text(&h), "1 of 2");

    h.update(|s, _| {
        s.snapshot.messages.push(
            serde_json::from_value(json!({
                "id": "m3",
                "role": "assistant",
                "content": "See you Friday.",
                "createdAt": 3
            }))
            .unwrap(),
        );
        sync(s);
    });
    h.settle();
    assert_eq!(status_text(&h), "1 of 3");
}

/// ts: a reply that keeps streaming faster than the refresh delay is still counted as it grows
#[test]
fn a_reply_that_keeps_streaming_faster_than_the_refresh_delay_is_still_counted_as_it_grows() {
    let mut h = mount_conversation();
    set_query(&mut h, "friday");
    assert_eq!(status_text(&h), "1 of 2");

    let mut streamed = String::new();
    let mut counted = false;
    for line in 0..20 {
        streamed.push_str(&format!("Friday line {line}\n"));
        let next = streamed.clone();
        h.update(|s, _| {
            s.snapshot.streaming_text = Some(next.clone());
            s.now += 25.0;
            sync(s);
        });
        h.settle();
        if status_text(&h) != "1 of 2" {
            counted = true;
            break;
        }
    }
    assert!(counted, "the count moved while the reply was still streaming");
}

/// ts: Esc closes the bar and gives focus back to what had it
#[test]
fn esc_closes_the_bar_and_gives_focus_back_to_what_had_it() {
    let mut h = Harness::mount(
        conversation_host(),
        |s, cx| {
            col()
                .w_full()
                .h_full()
                .child(el().key("composer-box").role("textbox").label("Message").focusable(true).h(32.0))
                .child(view(s, cx).grow(1.0).min_h(0.0))
        },
        (800.0, 600.0),
        true,
    );
    h.settle();
    h.focus("composer-box");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("composer-box"));

    // Open while message box has focus -> searchbox takes focus.
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(CHAT_FIND_INPUT_KEY));

    // Esc from searchbox closes bar and returns focus to message box.
    press_key(&mut h, Key::Escape, Mods::default());
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some("composer-box"));

    // Open again, move focus to Close find button, Esc closes and returns focus.
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    h.focus(CHAT_FIND_CLOSE_KEY);
    h.settle();
    press_key(&mut h, Key::Escape, Mods::default());
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some("composer-box"));
}

/// ts: ⌘F's bar closes on leaving the chat and stays closed on coming back
#[test]
fn cmd_f_bar_closes_on_leaving_the_chat_and_stays_closed_on_coming_back() {
    let mut h = mount_conversation();
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_some());

    // Leave to chat-b -> bar closes.
    h.update(|s, _| {
        s.snapshot.chat_id = "chat-b".to_owned();
        sync(s);
    });
    h.settle();
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_none(), "another chat has no bar");

    // Return to chat-a -> stays closed.
    h.update(|s, _| {
        s.snapshot.chat_id = "chat-a".to_owned();
        sync(s);
    });
    h.settle();
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_none(), "coming back doesn't reopen it");

    // ⌘F still opens it.
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    assert!(h.by_key(CHAT_FIND_BAR_KEY).is_some(), "⌘F still opens it");
}

#[test]
fn find_searches_rich_link_sr_only_context_and_the_empty_chat() {
    // 1. Rich links: React renders `<span className="sr-only"> (GitHub pull request)</span>`,
    //    which is not `aria-hidden` so `findChatMatches` searches it in both assistant and user
    //    messages.
    let mut host = FakeHost::new(
        "chat-rl",
        FakeHost::messages(json!([
            { "id": "m1", "role": "user", "content": "Review https://github.com/acme/app/pull/42 please.", "createdAt": 1 },
            { "id": "m2", "role": "assistant", "content": "See [the change](https://github.com/acme/app/pull/42).", "createdAt": 2 }
        ])),
    );
    host.reduced = true;
    sync(&mut host);
    let mut h = mount(host);
    set_query(&mut h, "pull request");
    assert_eq!(status_text(&h), "1 of 2", "both user and assistant rich links expose sr-only context to find");
    let rows: Vec<(String, usize, usize)> =
        h.state().ui.find.rows.iter().map(|r| (r.row_key.clone(), r.start, r.count)).collect();
    assert_eq!(rows, vec![("message:m1".to_owned(), 0, 1), ("reply:m1".to_owned(), 1, 1)]);

    // 2. Empty-chat message inside `[data-scroll-content]`.
    let mut empty_host = FakeHost::new("chat-empty", Vec::new());
    empty_host.reduced = true;
    empty_host.empty_state = Some(std::rc::Rc::new(|| {
        col()
            .child(text("Start a conversation"))
            .child(text("Connect a provider in Settings → Models & Providers → Providers to start."))
    }));
    sync(&mut empty_host);
    let mut h = mount(empty_host);
    set_query(&mut h, "connect a provider");
    assert_eq!(status_text(&h), "1 of 1", "empty-chat message is searched");
    assert_eq!(
        h.state().ui.find.rows.iter().map(|r| (r.row_key.as_str(), r.count)).collect::<Vec<_>>(),
        vec![(EMPTY_STATE_SLOT_KEY, 1)]
    );
}

#[test]
fn find_rescans_only_when_transcript_or_query_changes() {
    let mut h = mount_conversation();
    set_query(&mut h, "friday");
    assert_eq!(status_text(&h), "1 of 2");
    let scans_after_query = h.state().ui.find.scan_count;
    assert!(scans_after_query >= 1);

    // Idle open bar: advancing time past many 120 ms windows does zero rescans and schedules no wakeup.
    for _ in 0..10 {
        let mut wake = None;
        h.update(|s, _| {
            s.now += 200.0;
            wake = sync(s);
        });
        assert!(wake.is_none(), "idle open find bar must not schedule a 120 ms poll wakeup");
    }
    assert_eq!(
        h.state().ui.find.scan_count,
        scans_after_query,
        "idle open find bar must not rescan when neither transcript nor query changed"
    );

    // Changing the transcript inside the 120 ms window schedules a throttled wakeup, then rescans once.
    h.update(|s, _| {
        s.snapshot.messages.push(
            serde_json::from_value(json!({
                "id": "m3",
                "role": "assistant",
                "content": "Friday update.",
                "createdAt": 3
            }))
            .unwrap(),
        );
        sync(s);
    });
    h.settle();
    assert_eq!(status_text(&h), "1 of 3");
    let scans_after_change = h.state().ui.find.scan_count;
    assert_eq!(scans_after_change, scans_after_query + 1);

    // A second mutation inside the 120 ms throttle window defers until the window ends.
    let mut deferred_wake = None;
    h.update(|s, _| {
        s.now += 20.0;
        s.snapshot.messages.push(
            serde_json::from_value(json!({
                "id": "m4",
                "role": "assistant",
                "content": "Friday follow-up.",
                "createdAt": 4
            }))
            .unwrap(),
        );
        deferred_wake = sync(s);
    });
    h.settle();
    assert!(deferred_wake.is_some(), "mutation inside 120 ms window schedules a wakeup");
    assert_eq!(h.state().ui.find.scan_count, scans_after_change, "throttled inside 120 ms window");
    assert_eq!(status_text(&h), "1 of 3");

    // Once the 120 ms window elapses, it rescans once and then goes quiet again.
    let mut wake_after = None;
    h.update(|s, _| {
        s.now += 120.0;
        wake_after = sync(s);
    });
    h.settle();
    assert!(wake_after.is_none());
    assert_eq!(status_text(&h), "1 of 4");
    assert_eq!(h.state().ui.find.scan_count, scans_after_change + 1);

    // Quiet again after the change: no further rescans or wakeups.
    let mut wake = None;
    h.update(|s, _| {
        s.now += 500.0;
        wake = sync(s);
    });
    assert!(wake.is_none());
    assert_eq!(h.state().ui.find.scan_count, scans_after_change + 1);
}

#[test]
fn an_image_that_fails_to_decode_while_the_bar_is_open_is_counted_by_its_file_card() {
    // React's `MutationObserver` sees the picture swap for the file card; the rescan has to as
    // well, though no message changed.
    let mut host = FakeHost::new(
        "chat-img",
        FakeHost::messages(json!([
            { "id": "m1", "role": "user", "content": "Here it is.", "createdAt": 1, "attachments": [
                { "id": "a1", "name": "release-notes.png", "mimeType": "image/png", "kind": "image", "size": 68, "data": "iVBORw0KGgo=" }
            ] }
        ])),
    );
    host.reduced = true;
    sync(&mut host);
    let mut h = mount(host);
    set_query(&mut h, "release-notes");
    assert_eq!(h.state().ui.find.total, 0, "a decoding picture shows no file name");
    let scans = h.state().ui.find.scan_count;

    h.update(|s, _| {
        s.images.insert("a1".to_owned(), None);
        s.now += 200.0;
        sync(s);
    });
    h.settle();
    assert_eq!(status_text(&h), "1 of 1", "the failed image's file card name is counted");
    assert_eq!(h.state().ui.find.scan_count, scans + 1);
}

#[test]
fn find_fingerprint_avoids_full_rehash_and_slot_builds_when_revision_or_summary_fp_is_supplied() {
    // 1. Blank query never walks messages to compute a full fingerprint.
    let mut host = conversation_host();
    host.fork_summary = Some(("m1".to_owned(), std::rc::Rc::new(|| text("Fork summary text"))));
    let mut h = mount(host);
    assert_eq!(h.state().ui.find.full_fingerprint_count, 0, "blank query skips full content hashing");
    for _ in 0..5 {
        h.update(|s, _| {
            s.now += 200.0;
            sync(s);
        });
    }
    assert_eq!(h.state().ui.find.full_fingerprint_count, 0, "idle blank bar stays O(1)");

    // 2. A host providing `transcript_find_revision` skips full message hashing and
    //    `fork_summary_slot` construction during sync ticks, while still rescanning on revision
    //    bumps or query changes.
    let mut rev_host = conversation_host();
    rev_host.find_revision = Some(1);
    rev_host.fork_summary = Some(("m1".to_owned(), std::rc::Rc::new(|| text("Friday fork summary"))));
    let mut h = mount(rev_host);
    set_query(&mut h, "friday");
    assert_eq!(status_text(&h), "1 of 3", "initial scan includes the fork summary card");
    assert_eq!(h.state().ui.find.full_fingerprint_count, 0, "revision host never runs full message hash");
    let scans_before = h.state().ui.find.scan_count;
    h.state().fork_summary_calls.set(0);

    for _ in 0..10 {
        h.update(|s, _| {
            s.now += 200.0;
            let before = s.fork_summary_calls.get();
            sync(s);
            assert_eq!(
                s.fork_summary_calls.get(),
                before,
                "steady-state sync with revision never builds fork_summary_slot elements"
            );
        });
    }
    assert_eq!(h.state().ui.find.scan_count, scans_before, "unchanged revision triggers zero rescans");
    assert_eq!(h.state().ui.find.full_fingerprint_count, 0, "unchanged revision runs zero full hashes");

    // Bumping the revision rescans once and sees the newly appended match.
    h.update(|s, _| {
        s.snapshot.messages.push(
            serde_json::from_value(json!({
                "id": "m3",
                "role": "assistant",
                "content": "Friday follow-up.",
                "createdAt": 3
            }))
            .unwrap(),
        );
        s.find_revision = Some(2);
        s.now += 200.0;
        sync(s);
    });
    h.settle();
    assert_eq!(status_text(&h), "1 of 4");
    assert_eq!(h.state().ui.find.scan_count, scans_before + 1);
    assert_eq!(h.state().ui.find.full_fingerprint_count, 0);

    // 3. Even without `transcript_find_revision`, providing `fork_summary_fingerprint` avoids
    //    building `fork_summary_slot` on every message during sync fingerprinting, and a refresh
    //    computes the fingerprint once (not twice).
    let mut fp_host = conversation_host();
    fp_host.fork_summary = Some(("m1".to_owned(), std::rc::Rc::new(|| text("Friday summary"))));
    fp_host.fork_summary_fp = Some(100);
    let mut h = mount(fp_host);
    set_query(&mut h, "friday");
    assert_eq!(status_text(&h), "1 of 3");
    h.state().fork_summary_calls.set(0);
    let full_before = h.state().ui.find.full_fingerprint_count;

    h.update(|s, _| {
        s.now += 200.0;
        let before = s.fork_summary_calls.get();
        sync(s);
        assert_eq!(
            s.fork_summary_calls.get(),
            before,
            "fork_summary_fingerprint skips per-message fork_summary_slot builds on sync"
        );
    });
    assert_eq!(h.state().ui.find.full_fingerprint_count, full_before + 1);

    // When content changes and sync refreshes, find_fingerprint runs once for that tick (not twice).
    let full_before_refresh = h.state().ui.find.full_fingerprint_count;
    h.update(|s, _| {
        s.fork_summary_fp = Some(101);
        s.now += 200.0;
        sync(s);
    });
    assert_eq!(
        h.state().ui.find.full_fingerprint_count,
        full_before_refresh + 1,
        "sync_with_tx passes precomputed fingerprint into refresh_find_matches instead of hashing twice"
    );
}

/// rust-only (`#1158` UI-27): Home and End jump to the oldest and newest edges of a long
/// virtualized transcript when focused, while ignoring modified chords.
#[test]
fn home_and_end_jump_to_oldest_and_newest_edges_in_a_long_transcript() {
    let messages: Vec<_> = (0..120)
        .map(|i| {
            json!({
                "id": format!("long-{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("Turn {i} content with enough words to fill a tall virtualized list."),
                "createdAt": i + 1
            })
        })
        .collect();
    let mut host = FakeHost::new("long-edge", FakeHost::messages(serde_json::Value::Array(messages)));
    host.reduced = true;
    sync(&mut host);
    let mut h = Harness::mount(host, |s, cx| view(s, cx), (800.0, 600.0), true);
    // Start pinned at the bottom of the long conversation.
    h.update(|_, tx| tx.scroll_to_bottom_instant(aiden_feature_transcript::list::SCROLL_KEY));
    h.settle();
    let initial_pos = h.state().ui.scroll_pos.get().expect("scroll position recorded");
    assert!(initial_pos.max[1] > 500.0, "transcript overflows viewport: {initial_pos:?}");
    assert!(initial_pos.offset[1] > 200.0, "starts near bottom: {initial_pos:?}");

    h.focus(aiden_feature_transcript::list::SCROLL_KEY);
    assert_eq!(h.focused().as_deref(), Some(aiden_feature_transcript::list::SCROLL_KEY));
    // Modified chords (e.g. Cmd+Home, Shift+Home) are ignored by handle_edge_key so platform
    // shortcuts and text selection keep working.
    h.update(|s, tx| {
        let shift_home = rune::KeyEvent { key: Key::Home, mods: Mods { shift: true, ..Mods::default() } };
        assert!(
            !aiden_feature_transcript::list::handle_edge_key(s, &shift_home, tx),
            "Shift+Home is not intercepted by handle_edge_key"
        );
    });
    h.press("cmd+Home");
    h.advance(50.0);
    assert!(h.state().ui.scroll_pos.get().expect("pos").offset[1] > 200.0, "cmd+Home leaves scroll position untouched");

    // Plain Home jumps to the oldest message (offset 0) and pauses tail following.
    h.press("Home");
    h.advance(50.0);
    let top_pos = h.state().ui.scroll_pos.get().expect("top pos");
    assert!(top_pos.offset[1] <= 1.0, "Home jumps to top: {top_pos:?}");
    assert!(!h.state().ui.is_following(), "Home pauses tail follow");

    // Plain End jumps back to the newest message and resumes tail following.
    h.press("End");
    h.advance(50.0);
    let bot_pos = h.state().ui.scroll_pos.get().expect("bottom pos");
    assert!((bot_pos.max[1] - bot_pos.offset[1]).abs() <= 2.0, "End jumps to bottom: {bot_pos:?}");
    assert!(h.state().ui.is_following(), "End resumes tail follow");
}

/// ts: ChatFindBar with localSearch jumps to an unloaded older turn in TurnDeck via messageId
/// rust-only (`#1158` UI-27): Find in chat scans the entire long virtualized transcript
/// including off-screen oldest rows and steps cleanly between distant matches.
#[test]
fn chat_find_scans_full_virtualized_history_and_steps_across_distant_matches() {
    let messages: Vec<_> = (0..140)
        .map(|i| {
            let body = if i == 0 {
                "Earliest needle: zephyr-alpha at turn zero.".to_owned()
            } else if i == 139 {
                "Latest needle: zephyr-alpha at turn 139.".to_owned()
            } else {
                format!("Filler message {i} in the middle of a long thread.")
            };
            json!({
                "id": format!("vh-{i}"),
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": body,
                "createdAt": i + 1
            })
        })
        .collect();
    let mut host = FakeHost::new("long-find", FakeHost::messages(serde_json::Value::Array(messages)));
    host.reduced = true;
    sync(&mut host);
    let mut h = mount(host);
    h.update(|_, tx| tx.scroll_to_bottom_instant(aiden_feature_transcript::list::SCROLL_KEY));
    h.settle();

    set_query(&mut h, "zephyr-alpha");
    assert_eq!(status_text(&h), "1 of 2", "finds both off-screen oldest and newest matches");
    assert_eq!(h.state().ui.find.rows.len(), 2);
    assert_eq!(h.state().ui.find.rows[0].row_key, "message:vh-0");
    assert_eq!(h.state().ui.find.rows[1].row_key, "reply:vh-138");

    // Next steps from earliest to latest and wraps cleanly.
    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next button");
    h.click_node(&next);
    h.settle();
    assert_eq!(status_text(&h), "2 of 2");
    assert_eq!(h.state().ui.find.current, 1);

    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next button");
    h.click_node(&next);
    h.settle();
    assert_eq!(status_text(&h), "1 of 2");
    assert_eq!(h.state().ui.find.current, 0);
}
