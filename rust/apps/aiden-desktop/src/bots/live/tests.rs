//! port-of: renderer/main/bots/bot-panel.test.tsx
//!
//! The open chat's feed when it can't be read again, and the conversation it leaves on screen.

use std::cell::{Cell, RefCell};

use aiden_bot_runtime::live_projection::{BotLiveSessionState, SessionBotLiveEventBody};
use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;

use super::*;
use crate::app::WakeSlot;

fn conversation(seq: u64) -> RuntimeSnapshot {
    RuntimeSnapshot {
        bot_id: "bot-1".to_owned(),
        epoch: "epoch-1".to_owned(),
        seq,
        entries: Vec::new(),
        partial: Some("still here".to_owned()),
        state: BotLiveSessionState::Idle,
        question: None,
        handoff: None,
        access_request: None,
        plan: None,
        activity: None,
        queued: Vec::new(),
        active_routines: Vec::new(),
    }
}

/// An event some others came before.
fn after_a_gap() -> SessionBotLiveEvent {
    SessionBotLiveEvent {
        bot_id: "bot-1".to_owned(),
        epoch: "epoch-1".to_owned(),
        seq: 9,
        body: SessionBotLiveEventBody::Partial { text: Some("x".to_owned()) },
    }
}

/// ts: a gap that cannot be re-subscribed keeps the last view, flagged as failed, once retries run out
#[tokio::test(start_paused = true)]
async fn a_gap_that_cannot_be_resubscribed_keeps_the_last_view_flagged_as_failed_once_retries_run_out() {
    let mail = Arc::new(Mutex::new(Mail { watching: Some("bot-1".to_owned()), ..Mail::default() }));
    let (ui, _events) = UiSender::channel(WakeSlot::default());
    let (calls, feed) = (Cell::new(0), RefCell::new(None::<LiveSink>));
    let subscribe = |sink: LiveSink| {
        calls.set(calls.get() + 1);
        let answer = if calls.get() == 1 { Ok((conversation(1), ())) } else { Err("main went away".to_owned()) };
        feed.replace(Some(sink));
        async move { answer }
    };
    let mut pane = BotChatPaneState::default();
    let person = async {
        while locked(&mail).snapshot.is_none() {
            tokio::task::yield_now().await;
        }
        pane.on_snapshot(locked(&mail).snapshot.take().expect("the first view"));
        let sink = feed.borrow().clone().expect("the feed");
        sink.send(after_a_gap()).expect("an event");
        // Tried at once, then after 0.5 s, 1 s more and 1.5 s more.
        tokio::time::sleep(Duration::from_millis(2_900)).await;
        assert_eq!((calls.get(), locked(&mail).failure.clone()), (4, None), "still retrying");
    };
    tokio::join!(follow(subscribe, || async { None }, Arc::clone(&mail), ui, "bot-1".to_owned()), person);
    assert_eq!(calls.get(), 5, "the first view, the gap's re-subscribe and three retries");
    let failure = locked(&mail).failure.take().expect("it gave up");
    pane.on_live_failed(failure);
    assert_eq!(pane.snapshot().and_then(|view| view.partial.as_deref()), Some("still here"));
    assert!(pane.live_failed.is_some() && pane.live_stale);
}

/// ts: reload keeps the conversation on screen, marked stale, instead of blanking it
#[test]
fn reload_keeps_the_conversation_on_screen_marked_stale_instead_of_blanking_it() {
    let mut pane = BotChatPaneState { bot_id: "bot-1".to_owned(), ..BotChatPaneState::default() };
    pane.on_snapshot(pane_snapshot(&conversation(1)).expect("a view"));
    let asked = pane.handle_action(BotChatPaneAction::Reload);
    assert_eq!(asked, [BotChatEffect::SubscribeLive { bot_id: "bot-1".to_owned() }]);
    assert!(pane.snapshot().is_some() && pane.live_stale);
    pane.on_snapshot(pane_snapshot(&conversation(2)).expect("a view"));
    assert_eq!((pane.snapshot().map(|view| view.seq), pane.live_stale), (Some(2), false));
}

/// rust-only: only the last few Bots' conversations are kept, none of them one that was not read again,
/// and none of a deleted Bot (`use-bot-live.ts:35-56`).
#[test]
fn only_fresh_conversations_of_the_last_eight_bots_are_kept() {
    let mut views = LastViews::default();
    let of = |bot: usize| {
        let mut pane = BotChatPaneState { bot_id: format!("bot-{bot}"), ..BotChatPaneState::default() };
        let mut view = pane_snapshot(&conversation(1)).expect("a view");
        view.bot_id = pane.bot_id.clone();
        pane.on_snapshot(view);
        pane
    };
    for bot in 0..9 {
        views.keep(&of(bot));
    }
    let mut stale = of(9);
    stale.live_stale = true;
    views.keep(&stale);
    views.forget("bot-5");
    let shown = |bot: usize| {
        let mut pane = BotChatPaneState { bot_id: format!("bot-{bot}"), ..BotChatPaneState::default() };
        let mut epochs = LiveEpochs::new();
        views.show(&mut pane, &mut epochs);
        assert_eq!(pane.live_stale, pane.snapshot().is_some());
        !epochs.is_empty()
    };
    let kept: Vec<usize> = (0..10).filter(|bot| shown(*bot)).collect();
    assert_eq!(kept, [1, 2, 3, 4, 6, 7, 8]);
}
