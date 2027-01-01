//! port-of: renderer/components/composer-edit-last.test.tsx
//!
//! ↑ in an empty message box opens the history popover, live-fills the composer with past
//! prompts, and shows each prompt's paired reply. ↓ steps back down (and restores the empty draft
//! past the newest entry), Esc closes and restores without stopping an active reply, and Enter
//! keeps the prompt in the box. Alt+Enter (Edit in fork) is plan 8.2 and excluded to v0.2.

use aiden_composer_core::draft_store::{DraftDelivery, StageOptions};
use aiden_composer_core::history::composer_history_from_messages;
use aiden_composer_core::history::{BotEntry, HistoryEntry, ReplyStatus, composer_history_from_bot_entries};
use aiden_composer_core::mentions::{MentionCandidate, MentionKind};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    COMPOSER_INPUT_KEY, HISTORY_LIST_KEY, HISTORY_REPLY_KEY, WorkspaceEntry, deliver_draft, history_option_key,
    settle_history, unwind_blocked_history,
};
use aiden_protocol::ChatMessage;
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use super::{focused_on, mount, states, subtree_texts};

fn message(id: &str, role: &str, content: &str, created_at: i64) -> ChatMessage {
    aiden_json::from_value(aiden_json::json!({ "id": id, "role": role, "content": content, "createdAt": created_at }))
        .expect("message")
}

/// `ANSWERED`.
fn answered() -> Vec<ChatMessage> {
    vec![
        message("u1", "user", "Plan the release", 1_700_000_000_000),
        message("a1", "assistant", "Here is a full release plan.", 1_700_000_001_000),
        message("u2", "user", "Make it shorter", 1_700_000_060_000),
        message("a2", "assistant", "Shorter release plan ready.", 1_700_000_061_000),
    ]
}

/// `mount(chat(messages))`: the host derives history the way `Composer` does for a session chat.
fn mount_chat(messages: &[ChatMessage], generating: bool) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "README", 1)], Some("ws"));
    host.snap.has_messages = true;
    host.snap.is_generating = generating;
    host.history_entries = composer_history_from_messages(messages, None);
    host.workspace_files =
        vec![MentionCandidate { path: "README.md".into(), name: "README.md".into(), kind: MentionKind::File }];
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h
}

fn history_open(h: &Harness<FakeComposerHost>) -> bool {
    h.by_role("listbox", "Message history").is_some()
}

fn reply_text(h: &Harness<FakeComposerHost>) -> String {
    h.by_key(HISTORY_REPLY_KEY).expect("paired reply region");
    subtree_texts(h, HISTORY_REPLY_KEY).join(" ")
}

fn selected(h: &Harness<FakeComposerHost>, name: &str) -> bool {
    states(h, "option", name).iter().any(|s| s == "selected")
}

/// `loadComposerDraft(chatId).text`: the last persisted draft, `""` when none was saved.
fn saved_draft(h: &Harness<FakeComposerHost>) -> String {
    h.state().persisted_drafts.last().cloned().unwrap_or_default()
}

/// ts: ↑ opens history, live-fills past prompts with paired replies, places caret at end, and ↓ returns to empty
#[test]
fn arrow_up_opens_history_live_fills_past_prompts_and_arrow_down_returns_to_empty() {
    let mut h = mount_chat(&answered(), false);

    h.press("ArrowUp");
    h.settle();
    assert_eq!(h.state().draft(), "Make it shorter");
    assert_eq!(h.state().state.edit.focus, "Make it shorter".len());
    assert!(history_open(&h), "history listbox is visible");
    let a11y = h.a11y().to_string();
    assert!(a11y.contains(HISTORY_LIST_KEY), "the message box controls the history listbox: {a11y}");
    assert!(reply_text(&h).contains("Previous reply"));
    assert!(reply_text(&h).contains("Shorter release plan ready."));

    let options = h.all_by_role("option");
    assert_eq!(options.len(), 2);
    assert!(selected(&h, "Make it shorter"));
    assert!(!selected(&h, "Plan the release"));
    assert!(a11y.contains(&history_option_key("u2")), "aria-activedescendant names the selected option");

    // Hovering an older row must NOT hijack keyboard selection or desync the textarea.
    let (x, y) = h.by_key(&history_option_key("u1")).expect("older row").center();
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    assert!(selected(&h, "Make it shorter"));
    assert_eq!(h.state().draft(), "Make it shorter");

    // Second ↑ steps to the older prompt and updates the paired reply preview.
    h.press("ArrowUp");
    h.settle();
    assert_eq!(h.state().draft(), "Plan the release");
    assert!(selected(&h, "Plan the release"));
    assert!(reply_text(&h).contains("Here is a full release plan."));

    // ↓ steps back to newest, then ↓ again closes history and restores empty draft.
    h.press("ArrowDown");
    h.settle();
    assert_eq!(h.state().draft(), "Make it shorter");
    assert!(history_open(&h));

    h.press("ArrowDown");
    h.settle();
    assert_eq!(h.state().draft(), "");
    assert!(!history_open(&h));
}

/// ts: browsing history does not pollute localStorage draft until committed or detached
#[test]
fn browsing_history_does_not_pollute_draft_until_committed_or_detached() {
    let mut h = mount_chat(&answered(), false);

    // Open and step through history — the saved draft stays empty.
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    assert_eq!(saved_draft(&h), "");

    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Plan the release");
    assert_eq!(saved_draft(&h), "");

    // Escape leaves the saved draft empty.
    h.press("Escape");
    assert_eq!(h.state().draft(), "");
    assert_eq!(saved_draft(&h), "");

    // Unmounting while browsing leaves the saved draft empty.
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    assert_eq!(saved_draft(&h), "");
    drop(h);

    // Remounting, opening, and committing with Enter persists the draft.
    let mut h = mount_chat(&answered(), false);
    h.press("ArrowUp");
    h.press("Enter");
    assert_eq!(saved_draft(&h), "Make it shorter");
}

/// ts: Escape closes history and restores empty draft without stopping an active reply
#[test]
fn escape_closes_history_and_restores_empty_draft_without_stopping_active_reply() {
    let mut h = mount_chat(&answered(), true);

    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    assert!(history_open(&h));

    // First Escape closes history and restores empty box — does NOT stop generation.
    h.press("Escape");
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "");
    assert_eq!(h.state().stops, 0, "Escape dismissed history rather than stopping the running reply");

    // Second Escape on the now-empty box stops generation as usual.
    h.press("Escape");
    assert_eq!(h.state().stops, 1);
}

/// ts: Enter commits recalled prompt without sending; Alt+Enter forks settled turns unless session-blocked
#[test]
fn enter_commits_recalled_prompt_without_sending_alt_enter_forks_settled_turns_unless_session_blocked() {
    let mut h = mount_chat(&answered(), false);
    let forkable: std::collections::BTreeSet<String> = ["u1".to_owned(), "u2".to_owned()].into_iter().collect();
    h.rt.state.history_entries = composer_history_from_messages(&answered(), Some(&forkable));
    h.rt.state.supports_history_fork = true;

    h.press("ArrowUp");
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Plan the release");

    // Plain Enter closes history and keeps the recalled prompt in the box.
    h.press("Enter");
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "Plan the release");
    assert!(h.state().sent.is_empty(), "first Enter commits the recalled text for review/editing");

    // When slashSessionBlockedReason is set, Alt+Enter does not fork.
    h.update(|s, _| {
        s.state.edit = rune::TextEdit::new("");
        s.slash_session_blocked_reason = Some("Reload Aiden first.".to_owned());
    });
    h.focus(COMPOSER_INPUT_KEY);
    h.press("ArrowUp");
    h.press("alt+Enter");
    h.settle();
    assert!(h.state().forks.is_empty());
    assert!(h.state().sent.is_empty());

    // Once unblocked, Alt+Enter forks just before the highlighted prompt.
    h.update(|s, _| s.slash_session_blocked_reason = None);
    h.press("alt+Enter");
    h.settle();
    assert_eq!(h.state().forks, [("u2".to_owned(), "before".to_owned())]);
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "");
}

/// ts: caret keys (including Shift+↑, Meta+↑, PageUp) detach history; popover pointerDown preserves focus
#[test]
fn caret_keys_detach_history_and_popover_click_preserves_focus() {
    let mut h = mount_chat(&answered(), false);

    for chord in ["ArrowLeft", "Shift+ArrowUp", "cmd+ArrowUp", "PageUp"] {
        h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
        h.focus(COMPOSER_INPUT_KEY);
        h.press("ArrowUp");
        assert!(history_open(&h));
        h.press(chord);
        h.settle();
        assert!(!history_open(&h), "{chord} detaches history");
        assert_eq!(h.state().draft(), "Make it shorter");
    }

    // Pressing on the reply footer keeps focus in the message box, so history stays open.
    h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
    h.focus(COMPOSER_INPUT_KEY);
    h.press("ArrowUp");
    h.settle();
    let (x, y) = h.by_key(HISTORY_REPLY_KEY).expect("reply footer").center();
    h.rt.pointer_down(x, y);
    h.rt.frame(0.0);
    h.rt.pointer_up(x, y);
    h.settle();
    assert!(history_open(&h), "history stays open");
    assert!(focused_on(&h, COMPOSER_INPUT_KEY));

    // Clicking a row selects it directly and closes history.
    assert!(h.click(&history_option_key("u1")));
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "Plan the release");
}

/// ts: ↑ is left alone with text, modifiers, IME composition, or an open overlay layer
#[test]
fn arrow_up_is_left_alone_with_text_modifiers_ime_or_overlay() {
    let mut h = mount_chat(&answered(), false);

    h.type_text("first line");
    h.press("ArrowUp");
    assert!(!history_open(&h), "the caret moves instead");
    assert_eq!(h.state().draft(), "first line");

    h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Shift+ArrowUp");
    h.press("alt+ArrowUp");
    h.rt.ime(rune::Ime::Preedit("a".to_owned(), Some((0, 1)), Vec::new()));
    h.rt.frame(0.0);
    h.press("ArrowUp");
    h.rt.ime(rune::Ime::Disabled);
    h.rt.frame(0.0);
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "");

    // An open overlay layer (e.g. a popover or modal) blocks ↑ from opening history.
    h.rt.state.overlay_open = true;
    h.press("ArrowUp");
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "");
}

/// ts: Bot chats and unanswered prompts support ↑ history without offering Edit in fork
#[test]
fn bot_chats_and_unanswered_prompts_support_arrow_up_without_edit_in_fork() {
    let bot_history = vec![
        HistoryEntry {
            id: "b-u1".into(),
            prompt: "Check the inbox".into(),
            prompt_preview: "Check the inbox".into(),
            reply_preview: Some("3 unread messages found.".into()),
            reply_status: ReplyStatus::Answered,
            created_at: None,
            time_label: None,
            attachment_count: None,
            fork_message_id: None,
        },
        HistoryEntry {
            id: "b-u2".into(),
            prompt: "Summarize the first one".into(),
            prompt_preview: "Summarize the first one".into(),
            reply_preview: None,
            reply_status: ReplyStatus::Pending,
            created_at: None,
            time_label: None,
            attachment_count: None,
            fork_message_id: None,
        },
    ];
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "bot:b1".into();
    host.snap.has_messages = true;
    host.history_entries = bot_history;
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);

    h.press("ArrowUp");
    h.settle();
    assert_eq!(h.state().draft(), "Summarize the first one");
    assert!(reply_text(&h).contains("Waiting for reply"));
    assert!(!reply_text(&h).contains("edit in fork"));

    // Alt+Enter does nothing without fork support and must not submit.
    h.press("alt+Enter");
    assert!(h.state().sent.is_empty());

    // Stepping up shows the answered Bot turn and its reply.
    h.press("ArrowUp");
    h.settle();
    assert_eq!(h.state().draft(), "Check the inbox");
    assert!(reply_text(&h).contains("3 unread messages found."));
}

/// rust-only (`composerHistoryFromBotEntries` statuses as the popover labels them): stopped,
/// failed and unanswered Bot turns read as Reply stopped, Reply failed and No reply.
#[test]
fn bot_turn_statuses_label_the_paired_reply() {
    let bot_entries = vec![
        BotEntry::User { id: "b1".into(), text: "Stopped ask".into(), image_count: 0, at: Some(1.0) },
        BotEntry::Assistant { text: "".into(), stop_reason: Some("aborted".into()), error_message: None },
        BotEntry::User { id: "b2".into(), text: "Failed ask".into(), image_count: 0, at: Some(2.0) },
        BotEntry::FailedTurn { error_message: Some("Timeout".into()) },
        BotEntry::User { id: "b3".into(), text: "Unanswered ask".into(), image_count: 0, at: Some(3.0) },
        BotEntry::User { id: "b4".into(), text: "Pending ask".into(), image_count: 0, at: Some(4.0) },
    ];
    let mut host = FakeComposerHost::new();
    host.history_entries = composer_history_from_bot_entries(&bot_entries);
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);

    for (draft, status) in [
        ("Pending ask", "Waiting for reply…"),
        ("Unanswered ask", "No reply"),
        ("Failed ask", "Reply failed"),
        ("Stopped ask", "Reply stopped"),
    ] {
        h.press("ArrowUp");
        h.settle();
        assert_eq!(h.state().draft(), draft);
        assert!(reply_text(&h).contains(status), "{draft}: {}", reply_text(&h));
    }
}

/// ts: recalling a /command or @mention prompt suppresses both palettes during browsing, on commit, and on blur
#[test]
fn recalling_slash_or_mention_prompt_suppresses_palettes_during_browse_commit_and_blur() {
    let trigger_chat = vec![
        message("u1", "user", "/compact", 1),
        message("a1", "assistant", "Compacted.", 2),
        message("u2", "user", "check @READ", 3),
        message("a2", "assistant", "Checked README.", 4),
    ];
    let mut h = mount_chat(&trigger_chat, false);
    let files = |h: &Harness<FakeComposerHost>| h.by_role("listbox", "Workspace files").is_some();
    let slash = |h: &Harness<FakeComposerHost>| h.by_role("listbox", "Slash commands").is_some();
    let clear = |h: &mut Harness<FakeComposerHost>| {
        h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
        h.focus(COMPOSER_INPUT_KEY);
    };
    let blur = |h: &mut Harness<FakeComposerHost>| {
        h.focus("composer-attach");
        h.settle();
    };

    // Browsing `@READ`: mention picker stays closed.
    h.press("ArrowUp");
    h.settle();
    assert_eq!(h.state().draft(), "check @READ");
    assert!(history_open(&h));
    assert!(!files(&h));

    // Committing `@READ` with Enter keeps mention picker closed.
    h.press("Enter");
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "check @READ");
    assert!(!files(&h));

    // Blurring while browsing `@READ` also keeps mention picker closed.
    clear(&mut h);
    h.press("ArrowUp");
    blur(&mut h);
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "check @READ");
    assert!(!files(&h));

    // Blurring while browsing `/compact` keeps slash palette closed.
    clear(&mut h);
    h.press("ArrowUp");
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "/compact");
    blur(&mut h);
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "/compact");
    assert!(!slash(&h));

    // The first typed edit of a recalled `/compact` leaves history and keeps the slash palette closed.
    clear(&mut h);
    h.press("ArrowUp");
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "/compact");
    h.press("Backspace");
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "/compac");
    assert!(!slash(&h));

    // The same holds for a recalled `@READ` mention.
    clear(&mut h);
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "check @READ");
    h.press("Backspace");
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "check @REA");
    assert!(!files(&h));
}

/// ts: external staged text and slashPaletteBlocked cleanly unwind transient history browsing
#[test]
fn external_staged_text_and_blocked_state_unwind_transient_history() {
    let mut h = mount_chat(&answered(), false);

    // External staged text merges onto the saved draft (""), not onto the browsed prompt.
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    h.update(|s, _| {
        deliver_draft(
            s,
            DraftDelivery::Staged {
                text: "Follow-up from visual".to_owned(),
                options: StageOptions { once: false, notice: Some(None) },
            },
        );
    });
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "Follow-up from visual");

    // slashPaletteBlocked (e.g. an approval card appearing) dismisses back to the saved draft ("").
    h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
    h.focus(COMPOSER_INPUT_KEY);
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    h.rt.state.composer_history_blocked = true;
    h.update(|s, _| unwind_blocked_history(s));
    h.settle();
    assert!(!history_open(&h));
    assert_eq!(h.state().draft(), "");
}

/// rust-only (the effect on `reconciledHistory` in renderer/components/composer.tsx:1373-1385): the
/// box follows when the sent messages change under open history, and keeps the keyboard.
#[test]
fn open_history_follows_the_messages_of_the_chat() {
    let mut h = mount_chat(&answered(), false);
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Make it shorter");
    h.update(|s, _| {
        s.history_entries.pop();
        assert!(settle_history(s));
        assert!(!settle_history(s), "once is enough");
    });
    h.settle();
    assert_eq!(h.state().draft(), "Plan the release");
    assert!(history_open(&h) && selected(&h, "Plan the release"));

    h.update(|s, _| {
        s.history_entries.clear();
        assert!(settle_history(s));
    });
    h.settle();
    assert!(!history_open(&h));
    assert_eq!((h.state().draft(), saved_draft(&h).as_str()), ("", ""));
    h.type_text("Still typing");
    assert_eq!(h.state().draft(), "Still typing", "the box kept the keyboard");
}

/// rust-only: Electron puts the text the model got into the box, with the tags of its quotes
#[test]
fn a_recalled_message_brings_its_quotes_back_as_chips() {
    use aiden_composer_core::text_quotes::{QuoteRole, QuoteSource, TextQuote, format_text_quotes_for_prompt};
    let quote = TextQuote {
        id: "q".to_owned(),
        source: QuoteSource::Message { role: QuoteRole::Assistant, message_id: None },
        text: "Retry forever.".to_owned(),
        truncated: false,
    };
    let sent = format_text_quotes_for_prompt(std::slice::from_ref(&quote), "Why forever?");
    let only_quote = format_text_quotes_for_prompt(&[quote], "");
    let mut h = mount_chat(&[message("u1", "user", &sent, 1), message("u2", "user", &only_quote, 2)], false);
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "");
    assert!(selected(&h, "Retry forever."), "a message of a quote alone is named by it");
    h.press("ArrowUp");
    assert_eq!(h.state().draft(), "Why forever?");
    assert!(h.state().state.chips.is_empty());

    h.press("Escape");
    assert!(h.state().state.chips.is_empty(), "nothing was taken");
    h.press("ArrowUp");
    h.press("ArrowUp");
    h.press("Enter");
    h.settle();
    assert!(!history_open(&h));
    let state = &h.state().state;
    assert_eq!((state.edit.text.as_str(), state.chips.quotes.len()), ("Why forever?", 1));
}
