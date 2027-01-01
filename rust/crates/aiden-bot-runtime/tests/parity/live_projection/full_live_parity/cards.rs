//! Connect cards in open Bot chats, as main v0.74 (#1105) keeps them current.
//!
//! port-of: main/services/bot-runtime/live-projection.test.ts

use super::*;

fn card_conversation(id: &str, plugin_id: &str) -> Arc<FakeConversation> {
    let card = json!({ "type": "connect_card", "pluginId": plugin_id, "reason": "Notes", "status": "pending" });
    FakeConversation::new(id, vec![entry(1, BOT_CONNECT_CARD_ENTRY_KIND, Some(card), vec![])], HashMap::new())
}

fn cards_projection(
    conversations: HashMap<&'static str, Arc<FakeConversation>>,
    status: impl Fn(String) -> LiveBoxFuture<Result<BotConnectCardStatus, String>> + Send + Sync + 'static,
) -> SessionBotLiveProjection {
    create_session_live_projection(SessionLiveProjectionDeps {
        conversation: Arc::new(move |bot_id| {
            let conversation = Arc::clone(&conversations[bot_id.as_str()]);
            Box::pin(async move { Ok(conversation as Arc<dyn LiveConversationPort>) })
        }),
        state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Idle) })),
        question: None,
        handoff: None,
        access_request: None,
        plan: None,
        quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
        approval_pending: None,
        issue_pending: None,
        now: None,
        run_starts: None,
        connect_card_status: Some(Arc::new(move |bot_id, _| status(bot_id))),
        schedule: None,
        max_pending: None,
        max_pending_bytes: None,
        coalesce_window_ms: None,
        classify_retry_ms: Some(5),
        new_epoch: None,
        on_run_settled: None,
        on_error: None,
    })
}

fn first_card_status(entries: &[Arc<LiveTranscriptEntry>]) -> Option<BotConnectCardStatus> {
    entries.iter().find_map(|entry| match entry.as_ref() {
        LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
        _ => None,
    })
}

#[tokio::test]
async fn a_card_that_could_not_be_read_is_read_again_in_an_idle_chat() {
    let lookups = Arc::new(AtomicUsize::new(0));
    let asked = Arc::clone(&lookups);
    let conversations = HashMap::from([("bot:a", card_conversation("conv:a", "notion"))]);
    let proj = cards_projection(conversations, move |_| {
        let first = asked.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if first { Err("The Keychain did not answer.".to_owned()) } else { Ok(BotConnectCardStatus::Connected) }
        })
    });
    let tape = Recorder::new();
    let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
    tape.start(sub.snapshot.clone());
    let shown = || tape.view().and_then(|view| first_card_status(&view.entries));
    assert_eq!(shown(), Some(BotConnectCardStatus::Pending));
    wait_for(|| shown() == Some(BotConnectCardStatus::Connected), "the card is read again").await;
    assert_eq!(lookups.load(Ordering::SeqCst), 2);
    sub.unsubscribe();
    proj.close(None).await;
}

/// ts: a pending connect card ignores unchanged streaming frames and updates via refreshConnectCards mid-reply
#[tokio::test]
async fn a_pending_connect_card_ignores_unchanged_streaming_frames_and_updates_via_refresh_connect_cards_mid_reply() {
    let dismissed = Arc::new(AtomicBool::new(false));
    let dismissed_c = Arc::clone(&dismissed);
    let lookups = Arc::new(AtomicUsize::new(0));
    let lookups_c = Arc::clone(&lookups);
    let card_entry = entry(
        1,
        BOT_CONNECT_CARD_ENTRY_KIND,
        Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": "Notes", "status": "pending" })),
        vec![],
    );
    let conv = FakeConversation::new("conv:a", vec![card_entry.clone()], HashMap::new());
    let conv_c = Arc::clone(&conv);
    let proj = create_session_live_projection(SessionLiveProjectionDeps {
        conversation: Arc::new(move |_| {
            let c = Arc::clone(&conv_c);
            Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
        }),
        state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "1".to_owned() }) })),
        question: None,
        handoff: None,
        access_request: None,
        plan: None,
        quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
        approval_pending: None,
        issue_pending: None,
        now: None,
        run_starts: None,
        connect_card_status: Some(Arc::new(move |_, card| {
            lookups_c.fetch_add(1, Ordering::SeqCst);
            let dis = dismissed_c.load(Ordering::SeqCst);
            Box::pin(async move {
                Ok(if dis && card.plugin_id == "notion" { BotConnectCardStatus::Dismissed } else { card.status })
            })
        })),
        schedule: None,
        max_pending: None,
        max_pending_bytes: None,
        coalesce_window_ms: None,
        classify_retry_ms: None,
        new_epoch: None,
        on_run_settled: None,
        on_error: None,
    });
    let tape = Recorder::new();
    let sub = proj.subscribe("bot:a", tape.sink()).await.unwrap();
    tape.start(sub.snapshot.clone());
    let card_status = |rec: &Recorder| {
        rec.view().and_then(|v| {
            v.entries.iter().find_map(|e| match e.as_ref() {
                LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
                _ => None,
            })
        })
    };
    assert_eq!(card_status(&tape), Some(BotConnectCardStatus::Pending));

    // Stream reply text frame (same entries, no new entry).
    dismissed.store(true, Ordering::SeqCst);
    let mut docs = HashMap::new();
    docs.insert(
        "pi.live".to_owned(),
        json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "word word" }] } } }),
    );
    let lookups_before = lookups.load(Ordering::SeqCst);
    conv.emit_frame(vec![card_entry], docs).await;
    wait_for(|| tape.view().unwrap().partial.is_some(), "the streamed reply text").await;
    assert_eq!(lookups.load(Ordering::SeqCst), lookups_before, "streamed text asks for no card's status");
    assert_eq!(card_status(&tape), Some(BotConnectCardStatus::Pending));
    proj.refresh_connect_cards(Some("bot:a")).await;
    wait_for(|| card_status(&tape) == Some(BotConnectCardStatus::Dismissed), "dismissed by a refresh").await;
    assert_eq!(tape.view().unwrap().entries.len(), 1);
    assert!(tape.view().unwrap().partial.is_some());
    sub.unsubscribe();
    proj.close(None).await;
}

/// ts: a durable pending connect card that resolved to connected still re-resolves on late subscribe and refreshConnectCards
#[tokio::test]
async fn a_durable_pending_connect_card_that_resolved_to_connected_still_re_resolves_on_late_subscribe_and_refresh_connect_cards()
 {
    let live_status = Arc::new(Mutex::new(BotConnectCardStatus::Connected));
    let status_c = Arc::clone(&live_status);
    let card_entry = entry(
        1,
        BOT_CONNECT_CARD_ENTRY_KIND,
        Some(json!({ "type": "connect_card", "pluginId": "notion", "reason": "Notes", "status": "pending" })),
        vec![],
    );
    let conv = FakeConversation::new("conv:a", vec![card_entry.clone()], HashMap::new());
    let conv_c = Arc::clone(&conv);
    let proj = create_session_live_projection(SessionLiveProjectionDeps {
        conversation: Arc::new(move |_| {
            let c = Arc::clone(&conv_c);
            Box::pin(async move { Ok(c as Arc<dyn LiveConversationPort>) })
        }),
        state: Arc::new(|_| Box::pin(async { Ok(BotLiveSessionState::Running { submission_id: "1".to_owned() }) })),
        question: None,
        handoff: None,
        access_request: None,
        plan: None,
        quiet_inputs: Arc::new(|_, _| Box::pin(async { Ok(HashMap::new()) })),
        approval_pending: None,
        issue_pending: None,
        now: None,
        run_starts: None,
        connect_card_status: Some(Arc::new(move |_, card| {
            let st = *status_c.lock().unwrap();
            Box::pin(async move { Ok(if card.plugin_id == "notion" { st } else { card.status }) })
        })),
        schedule: None,
        max_pending: None,
        max_pending_bytes: None,
        coalesce_window_ms: None,
        classify_retry_ms: None,
        new_epoch: None,
        on_run_settled: None,
        on_error: None,
    });
    let card_status_of = |entries: &[Arc<LiveTranscriptEntry>]| {
        entries.iter().find_map(|e| match e.as_ref() {
            LiveTranscriptEntry::ConnectCard { card, .. } => Some(card.status),
            _ => None,
        })
    };
    let tape = Recorder::new();
    let first = proj.subscribe("bot:a", tape.sink()).await.unwrap();
    tape.start(first.snapshot.clone());
    assert_eq!(card_status_of(&tape.view().unwrap().entries), Some(BotConnectCardStatus::Connected));

    *live_status.lock().unwrap() = BotConnectCardStatus::NeedsAccess;
    let second = proj.subscribe("bot:a", Recorder::new().sink()).await.unwrap();
    assert_eq!(card_status_of(&second.snapshot.entries), Some(BotConnectCardStatus::NeedsAccess));
    wait_for(
        || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::NeedsAccess),
        "needs_access pushed",
    )
    .await;
    second.unsubscribe();

    *live_status.lock().unwrap() = BotConnectCardStatus::Connected;
    proj.refresh_connect_cards(Some("bot:a")).await;
    wait_for(
        || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::Connected),
        "connected restored",
    )
    .await;

    *live_status.lock().unwrap() = BotConnectCardStatus::Pending;
    let mut docs = HashMap::new();
    docs.insert(
        "pi.live".to_owned(),
        json!({ "run": { "inputs": [1] }, "generation": { "message": { "content": [{ "type": "text", "text": "streaming" }] } } }),
    );
    conv.emit_frame(vec![card_entry], docs).await;
    proj.refresh_connect_cards(None).await;
    wait_for(
        || card_status_of(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::Pending),
        "reverted pending status",
    )
    .await;
    first.unsubscribe();
    proj.close(None).await;
}

/// ts: refreshConnectCards updates changed feeds without disk reads, emits nothing when unchanged, and skips feeds without cards
#[tokio::test]
async fn refresh_connect_cards_updates_changed_feeds_without_disk_reads_and_skips_feeds_without_cards() {
    let statuses = Arc::new(Mutex::new(HashMap::from([
        ("bot:cards".to_owned(), BotConnectCardStatus::Pending),
        ("bot:other".to_owned(), BotConnectCardStatus::Pending),
    ])));
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let conversations = HashMap::from([
        ("bot:cards", card_conversation("conv:1", "notion")),
        ("bot:other", card_conversation("conv:2", "linear")),
        ("bot:plain", FakeConversation::new("conv:3", vec![], HashMap::new())),
    ]);
    let reads: Vec<_> = conversations.values().map(|conv| Arc::clone(&conv.context_reads)).collect();
    let (statuses_c, asked_c) = (Arc::clone(&statuses), Arc::clone(&asked));
    let proj = cards_projection(conversations, move |bot_id| {
        asked_c.lock().unwrap().push(bot_id.clone());
        let status = statuses_c.lock().unwrap().get(&bot_id).copied();
        Box::pin(async move { status.ok_or_else(|| "no card".to_owned()) })
    });
    let (cards, other) = (Recorder::new(), Recorder::new());
    let first = proj.subscribe("bot:cards", cards.sink()).await.unwrap();
    cards.start(first.snapshot.clone());
    let second = proj.subscribe("bot:other", other.sink()).await.unwrap();
    other.start(second.snapshot.clone());
    let third = proj.subscribe("bot:plain", Recorder::new().sink()).await.unwrap();
    let read = || reads.iter().map(|count| count.load(Ordering::SeqCst)).sum::<usize>();
    let (read_before, seq) = (read(), cards.view().unwrap().seq);
    let take_asked = || {
        let mut bots = std::mem::take(&mut *asked.lock().unwrap());
        bots.sort_unstable();
        bots
    };
    take_asked();

    proj.refresh_connect_cards(None).await;
    assert_eq!(take_asked(), ["bot:cards", "bot:other"]);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(cards.view().unwrap().seq, seq, "an unchanged card sends nothing");

    statuses.lock().unwrap().insert("bot:cards".to_owned(), BotConnectCardStatus::Connected);
    statuses.lock().unwrap().insert("bot:other".to_owned(), BotConnectCardStatus::Dismissed);
    proj.refresh_connect_cards(Some("bot:cards")).await;
    assert_eq!(take_asked(), ["bot:cards"]);
    let shown = |tape: &Recorder| first_card_status(&tape.view().unwrap().entries);
    wait_for(|| shown(&cards) == Some(BotConnectCardStatus::Connected), "the one Bot's card").await;
    assert_eq!(shown(&other), Some(BotConnectCardStatus::Pending));

    proj.refresh_connect_cards(None).await;
    wait_for(|| shown(&other) == Some(BotConnectCardStatus::Dismissed), "the other Bot's card").await;
    assert_eq!(read(), read_before, "no transcript is read again");
    for sub in [first, second, third] {
        sub.unsubscribe();
    }
    proj.close(None).await;
}

/// ts: refreshConnectCards arriving while openFeed or ensureProjected is resolving cards does not lose the invalidation
#[tokio::test]
async fn refresh_connect_cards_during_the_opening_of_a_chat_is_not_lost() {
    let connected = Arc::new(AtomicBool::new(false));
    let (reading, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let (connected_c, reading_c, release_c) = (Arc::clone(&connected), Arc::clone(&reading), Arc::clone(&release));
    let conversations = HashMap::from([("bot:a", card_conversation("conv:1", "notion"))]);
    let proj = cards_projection(conversations, move |_| {
        // The first lookup reads the old status and answers after the app was connected.
        let (was, reading, release) =
            (connected_c.load(Ordering::SeqCst), Arc::clone(&reading_c), Arc::clone(&release_c));
        Box::pin(async move {
            if was {
                return Ok(BotConnectCardStatus::Connected);
            }
            reading.notify_one();
            release.notified().await;
            Ok(BotConnectCardStatus::Pending)
        })
    });
    let tape = Recorder::new();
    let subscribing = tokio::spawn({
        let (proj, sink) = (proj.clone(), tape.sink());
        async move { proj.subscribe("bot:a", sink).await.unwrap() }
    });
    reading.notified().await;
    connected.store(true, Ordering::SeqCst);
    let refreshing = tokio::spawn({
        let proj = proj.clone();
        async move { proj.refresh_connect_cards(None).await }
    });
    tokio::task::yield_now().await;
    release.notify_one();
    let sub = subscribing.await.unwrap();
    tape.start(sub.snapshot.clone());
    refreshing.await.unwrap();
    wait_for(
        || first_card_status(&tape.view().unwrap().entries) == Some(BotConnectCardStatus::Connected),
        "the connected status",
    )
    .await;
    sub.unsubscribe();
    proj.close(None).await;
}
