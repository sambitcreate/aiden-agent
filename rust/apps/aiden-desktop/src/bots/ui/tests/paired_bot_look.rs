//! rust-only: the look of a paired computer's Bot chat, beside the reference stories
//! `bot-chat-remote-*` of `rust/tools/reference-shots`, which read the same answers. With `AIDEN_SNAP_DIR` set, every state is drawn light and dark for a person to
//! compare.

mod formulas;

use std::path::Path;

use super::*;

pub(super) const BOT: &str = "bot-planner";

/// A story's conversation as the paired computer sends it.
fn wire(name: &str) -> RemoteBotSessionWire {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../parity/fixtures/bot-chat/stories")
        .join(format!("bot-chat-remote-{name}.json"));
    let story: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("the story's answers")).expect("valid answers");
    RemoteBotSessionWire::from_wire(&story["channels"]["remote:peerCall"]["value"]).expect("valid session")
}

/// A paired computer's Bot chat, open, with nothing read yet.
fn opened() -> (tempfile::TempDir, Harness<App>) {
    use aiden_feature_bots::bot_sidebar::PeerStatusKind;

    let (dir, mut app) = test_app();
    let (mut host, status, feed) =
        paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, BOT, "Planner");
    for granted in ["approval:respond", "bot:cards", "bot:access-requests", "bot:plans"] {
        host.capabilities.push(granted.to_owned());
    }
    app.bots_ui.sidebar.bots_data = Some(Vec::new());
    app.bots_ui.sidebar.remote_hosts = vec![host];
    app.bots_ui.sidebar.remote_statuses = vec![status];
    app.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed);
    let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: format!("/host/host-studio/bots/{BOT}/chat") });
        s.sync();
    });
    h.settle();
    (dir, h)
}

/// The paired computer sends a story's conversation in place of the one on show.
pub(super) fn show(name: &str) -> (tempfile::TempDir, Harness<App>) {
    let (dir, mut h) = opened();
    let mut wire = wire(name);
    h.update(|s, tx| {
        if let Some(activity) = &mut wire.activity {
            activity.started_at = s.env.clock.now_ms() - 65_000;
        }
        let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
        let inbox = &s.bots_ui.remote_bot_transport.inbox;
        remote_bot_lock(inbox).push(RemoteBotIncoming::Subscribed {
            generation,
            result: Ok(("bot_sub_1".to_owned(), RemoteBotStream::Streaming, None)),
        });
        remote_bot_lock(inbox).push(RemoteBotIncoming::Read { generation, request: 1, result: Ok(Box::new(wire)) });
        assert!(poll_remote_bot(s, tx));
    });
    h.settle();
    (dir, h)
}

/// Draws the window light and dark, when the pictures are asked for.
fn pictures(h: &mut Harness<App>, stem: &str) {
    let key = "AIDEN_SNAP_DIR";
    let Some(dir) = aiden_core::EnvSnapshot::capture([key]).get(key).map(str::to_owned) else { return };
    std::fs::create_dir_all(&dir).expect("the pictures' folder");
    for (mode, look) in [(aiden_theme::AppearanceMode::Dark, "dark"), (aiden_theme::AppearanceMode::Light, "light")] {
        h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
        });
        h.settle();
        h.snap_to(Path::new(&dir).join(format!("remote-{stem}-{look}.png"))).expect("the picture");
    }
}

fn rect(h: &Harness<App>, key: &str) -> [f32; 4] {
    h.by_key(key).unwrap_or_else(|| panic!("{key} is on the page")).info.rect
}

/// Every state draws in the one centred column, over the message box or what takes its place.
#[test]
fn a_paired_bots_chat_in_every_state() {
    let (_dir, mut h) = opened();
    assert!(h.by_role("status", "Loading chat").is_some());
    pictures(&mut h, "loading");
    for name in [
        "conversation",
        "events",
        "working",
        "question",
        "handoff",
        "access",
        "approval",
        "plan",
        "plan-active",
        "interrupted",
        "paused",
        "needs-model",
    ] {
        let (_dir, mut h) = show(name);
        if name != "needs-model" {
            let foot = rect(&h, "rb-footer");
            assert!(foot[2] <= 640.5, "{name}: the foot of the chat is one column wide: {foot:?}");
        }
        if name == "working" {
            // A follow-up may have a file and be spoken while the Bot answers (`composer.tsx:4534`).
            assert!(h.by_key("rb-attach").is_some() && h.by_key("rb-voice").is_some());
        }
        pictures(&mut h, name);
    }
}

/// `SafeMessageBubble` and `.chat-content-column`: an own message ends at the right of a centred
/// column, the Bot's reply starts at its left, and the message box is as wide as the column.
#[test]
fn an_own_message_stands_right_and_the_reply_left_in_a_centred_column() {
    let (_dir, mut h) = show("conversation");
    let (page, composer) = (rect(&h, "remote-bot-chat-view"), rect(&h, "rb-composer-card"));
    let middle = |rect: [f32; 4]| rect[0] + rect[2] / 2.0;
    assert!((middle(page) - middle(composer)).abs() <= 1.0, "{page:?} {composer:?}");
    assert!((composer[2] - 640.0).abs() <= 1.0, "{composer:?}");
    let own = h.by_key("rb-u-u1").expect("the own message").info.rect;
    let reply = h.by_key("rb-a-a2").expect("the reply").info.rect;
    assert!((own[0] + own[2] - composer[0] - composer[2]).abs() <= 1.0, "{own:?} {composer:?}");
    assert!((reply[0] - composer[0]).abs() <= 1.0, "{reply:?} {composer:?}");
    // The ••• of a message opens its menu, and Reply quotes the message in the box.
    assert!(h.click("rb-message-actions-u-u1"));
    h.settle();
    pictures(&mut h, "menu");
    assert!(h.click("rb-message-reply-u-u1"));
    h.settle();
    let draft = h.state().bots_ui.remote_bot.as_ref().expect("open").state.draft.clone();
    assert!(draft.starts_with("> Plan dinners"), "{draft}");
    h.update(|app, _| {
        let state = &mut app.bots_ui.remote_bot.as_mut().unwrap().state;
        state.draft.clear();
        (state.find_open, state.find_query) = (true, "list".to_owned());
    });
    h.settle();
    pictures(&mut h, "find");
}

/// Dictated words go to the paired computer's Bot they were spoken to, and to no other box.
#[test]
fn dictated_words_reach_the_box_of_the_paired_bot_they_were_spoken_to() {
    let (_dir, mut h) = show("conversation");
    h.update(|s, _| {
        s.bots_ui.voice_bot = Some(format!("host-studio/{BOT}"));
        assert!(crate::bots::chat_sync::take_transcript(s, "and oat milk"));
        s.bots_ui.voice_bot = Some("another-bot".to_owned());
        assert!(crate::bots::chat_sync::take_transcript(s, "not here"));
    });
    h.settle();
    let active = h.state().bots_ui.remote_bot.as_ref().expect("open");
    assert_eq!((active.state.draft.as_str(), active.edits.composer.text.as_str()), ("and oat milk", "and oat milk"));
    assert!(h.state().composer.edit.text.is_empty());
}
