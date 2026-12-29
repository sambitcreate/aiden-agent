//! What a Bot's own compaction reads, keeps and says about itself (pi-durable `generation.js:92-108`).

use aiden_bot_runtime::bot_proactive_tools::entry_brings_outside_content;

use super::*;

/// Compaction must summarize what was said, and the answer must still see the current message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_summarizes_the_real_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let transport = ScriptedTransport::new();
    let port = TestPort::new(Arc::clone(&transport), None);
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    for text in ["They like pears.", "Pears it is."] {
        let bodies = Arc::clone(&bodies);
        transport.push_stream(Arc::new(move |request, _| {
            bodies.lock().unwrap().push(serde_json::to_string(&request.messages).unwrap());
            Box::pin(async move { Ok(make_msg(text, 0.01, StopReason::Stop)) })
        }));
    }
    let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
    opts.compaction = BotExecutionCompactionConfig { enabled: true, ..BotExecutionCompactionConfig::default() };
    let reasons: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = Arc::clone(&reasons);
    opts.before_compact = Some(Arc::new(move |compaction| {
        heard.lock().unwrap().push(compaction.reason);
        Box::pin(async { Ok(None) })
    }));
    let s = BotExecutionSession::open(opts).await.unwrap();
    for _ in 0..4 {
        s.append_seed_entry("proof.seed", &"I like pears. ".repeat(250)).unwrap();
    }
    let sent = s.send(BotExecutionSendInput::new("A", "Which fruit?")).await.unwrap();
    assert!(matches!(
        s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
        BotExecutionReplyOutcome::Completed { .. }
    ));
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].contains("I like pears."), "the summary request must carry the conversation");
    assert!(!bodies[0].contains("Which fruit?"), "the message being answered is kept, not summarized");
    assert!(bodies[1].contains("Which fruit?"));
    assert!(bodies[1].contains("They like pears."), "the answer must see the summary");
    assert!(!bodies[1].contains("I like pears."), "the answer must not resend what was summarized");
    assert_eq!(*reasons.lock().unwrap(), ["threshold"], "what PreCompact hooks read as aiden_reason");
    s.shutdown().await;
}

/// What one Bot was asked to answer, with everything the provider was sent.
struct Chat {
    dir: tempfile::TempDir,
    port: Arc<TestPort>,
    transport: Arc<ScriptedTransport>,
    sent: Arc<Mutex<Vec<String>>>,
    reasons: Arc<Mutex<Vec<String>>>,
    provider_errors: Arc<AtomicUsize>,
    tools: Option<ToolsProvider>,
}

impl Chat {
    /// A Bot on a model with room for 512 tokens, compacting as the desktop's does. `questions`
    /// are the requests it can take.
    fn new(questions: &[&str]) -> Self {
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        for question in questions {
            let claim = BotExecutionClaim {
                id: (*question).to_owned(),
                request_id: (*question).to_owned(),
                ..make_claim("A", "high")
            };
            port.claims.lock().unwrap().insert((*question).to_owned(), claim);
        }
        Self {
            dir: tempfile::tempdir().unwrap(),
            port,
            transport,
            sent: Arc::default(),
            reasons: Arc::default(),
            provider_errors: Arc::default(),
            tools: None,
        }
    }

    fn answers(&self, message: AssistantMessage) {
        let sent = Arc::clone(&self.sent);
        self.transport.push_stream(Arc::new(move |request, _| {
            sent.lock().unwrap().push(serde_json::to_string(&request.messages).unwrap());
            let message = message.clone();
            Box::pin(async move { Ok(message) })
        }));
    }

    fn says(&self, text: &str) {
        self.answers(make_msg(text, 0.01, StopReason::Stop));
    }

    /// The provider refuses a request as too long.
    fn refuses(&self) {
        let mut refused = make_msg("", 0.0, StopReason::Error);
        refused.error_message = Some(TOO_LONG.to_owned());
        self.answers(refused);
    }

    async fn open(&self) -> BotExecutionSession {
        let mut options = base_options(self.dir.path().join("session.sqlite"), Arc::clone(&self.port));
        options.compaction = BotExecutionCompactionConfig::pi();
        options.tools = self.tools.clone();
        let reasons = Arc::clone(&self.reasons);
        options.before_compact = Some(Arc::new(move |compaction| {
            assert!(!compaction.entries.is_empty(), "a hook reads what is summarized away");
            assert!(compaction.first_kept.is_some());
            reasons.lock().unwrap().push(compaction.reason);
            Box::pin(async { Ok(None) })
        }));
        let errors = Arc::clone(&self.provider_errors);
        options.provider_error = Some(Arc::new(move |_, _, _| {
            errors.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }));
        BotExecutionSession::open(options).await.unwrap()
    }

    fn sent(&self) -> Vec<String> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }

    fn reasons(&self) -> Vec<String> {
        self.reasons.lock().unwrap().clone()
    }
}

const TOO_LONG: &str = "prompt is too long: 213462 tokens > 200000 maximum";

async fn ask(session: &BotExecutionSession, request: &str, text: &str) -> BotExecutionReplyOutcome {
    let sent = session.send(BotExecutionSendInput::new(request, text)).await.unwrap();
    session.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap()
}

fn answered(text: &str) -> BotExecutionReplyOutcome {
    BotExecutionReplyOutcome::Completed { text: text.to_owned() }
}

fn failed(detail: &str) -> BotExecutionReplyOutcome {
    BotExecutionReplyOutcome::Failed { reason: "model_error".to_owned(), detail: Some(detail.to_owned()) }
}

/// The kinds of all entries, and the text of the whole conversation as it is stored.
fn stored(session: &BotExecutionSession) -> (Vec<String>, String) {
    let entries = session.conversation().entries(EntryScanOrder::Ascending, 1_000, None).unwrap().items;
    let kinds = entries.iter().map(|entry| entry.kind.clone()).collect();
    (kinds, entries.iter().map(|entry| Value::Array(entry.model.clone()).to_string()).collect())
}

fn summaries(session: &BotExecutionSession) -> usize {
    stored(session).0.iter().filter(|kind| *kind == "pi.compaction").count()
}

/// About `tokens` tokens around `mark`.
fn long(mark: &str, tokens: usize) -> String {
    format!("{mark} {}", "word ".repeat(tokens * 4 / 5))
}

/// A Bot goes on answering far past its model's window: what is recent stays word for word, what is
/// older becomes a summary, and a restart reads the same chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_longer_than_the_window_goes_on() {
    const ROUNDS: usize = 12;
    let names: Vec<String> = (0..ROUNDS).map(|round| format!("ask-{round}")).collect();
    let chat = Chat::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut session = chat.open().await;
    let mut shortened = 0;
    for (round, name) in names.iter().enumerate() {
        // The provider's script: a summary first whenever this turn makes one.
        let sent = Arc::clone(&chat.sent);
        chat.transport.stream_handlers.lock().unwrap().clear();
        for _ in 0..4 {
            let sent = Arc::clone(&sent);
            chat.transport.push_stream(Arc::new(move |request, _| {
                let body = serde_json::to_string(&request.messages).unwrap();
                let text = if body.contains("<conversation>") { "Older things." } else { "Noted." };
                sent.lock().unwrap().push(body);
                let mut message = make_msg(text, 0.01, StopReason::Stop);
                message.usage.input = 0.0;
                message.usage.output = 0.0;
                message.usage.total_tokens = 0.0;
                Box::pin(async move { Ok(message) })
            }));
        }
        assert_eq!(ask(&session, name, &long(&format!("fact-{round}."), 100)).await, answered("Noted."));
        let sent = chat.sent();
        let (last, before) = sent.split_last().unwrap();
        assert!(before.len() <= 1, "one summary at most for one answer");
        shortened += before.len();
        assert!(last.len() < 512 * 4 + 1_000, "round {round} asks with {} bytes", last.len());
        assert!(last.contains(&format!("fact-{round}.")));
        if round > 0 {
            assert!(last.contains(&format!("fact-{}.", round - 1)), "round {round}: the recent part stays as it is");
        }
        assert_eq!(last.contains("Older things."), shortened > 0);
        if round == ROUNDS / 2 {
            session.shutdown().await;
            session = chat.open().await;
        }
    }
    assert!(shortened > 1, "the chat was shortened only {shortened} times");
    assert_eq!(summaries(&session), shortened);
    assert_eq!(chat.reasons(), vec!["threshold"; shortened]);
    let current = session.conversation().context(None).unwrap().entries;
    assert!(!entry_brings_outside_content(&current[0]), "a summary of the person's own words is still theirs");
    let (_, text) = stored(&session);
    assert!((0..ROUNDS).all(|round| text.contains(&format!("fact-{round}."))), "nothing the person said is lost");
    session.shutdown().await;
}

/// The provider says that the request was too long: the chat is shortened and the question goes
/// again, and nobody hears of the failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_refused_as_too_long_is_shortened_and_sent_again() {
    let chat = Chat::new(&["one", "two"]);
    let session = chat.open().await;
    let story = long("The pears are ripe.", 60);
    chat.says(&story);
    assert_eq!(ask(&session, "one", "How are the pears?").await, answered(&story));
    chat.refuses();
    chat.says("Pears came up.");
    chat.says("They are ripe.");
    let _ = chat.sent();
    assert_eq!(ask(&session, "two", "And the pears?").await, answered("They are ripe."));

    let sent = chat.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent[1].contains("The pears are ripe."), "the summary reads the conversation");
    assert!(sent[2].contains("Pears came up.") && sent[2].contains("And the pears?"));
    assert!(!sent[2].contains("The pears are ripe."), "what is sent again is shorter, though the answer was recent");
    assert_eq!(chat.reasons(), ["overflow"]);
    assert_eq!(chat.provider_errors.load(Ordering::SeqCst), 0);
    let (_, text) = stored(&session);
    assert!(!text.contains(TOO_LONG), "the refusal is no answer");
    session.shutdown().await;
}

/// Still too long after that: the refusal is the answer, once, and nothing is asked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_refusal_ends_the_turn() {
    let chat = Chat::new(&["one", "two"]);
    let session = chat.open().await;
    chat.says("Noted.");
    ask(&session, "one", &long("The pears are ripe.", 60)).await;
    chat.refuses();
    chat.says("Pears came up.");
    chat.refuses();
    chat.says("never asked");
    let _ = chat.sent();
    assert_eq!(ask(&session, "two", "And the pears?").await, failed(TOO_LONG));
    assert_eq!(chat.sent().len(), 3);
    assert_eq!(chat.reasons(), ["overflow"]);
    assert_eq!(summaries(&session), 1);
    wait_for(|| chat.provider_errors.load(Ordering::SeqCst) == 1, "the person is told once").await;
    session.shutdown().await;
}

/// A summary that is cut off, empty or a tool call fails the turn and leaves the chat as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_summary_leaves_the_chat_as_it_was() {
    let cases = [
        (
            make_msg("Half of", 0.01, StopReason::Length),
            "Compaction failed: Summarization hit the token limit; the summary is incomplete",
        ),
        (make_msg(" \n", 0.01, StopReason::Stop), "Compaction failed: Summarization produced no text"),
        (make_tool_msg("look", json!({})), "Compaction failed: Summarization attempted to call a tool"),
    ];
    for (summary, why) in cases {
        let chat = Chat::new(&["one", "two"]);
        let session = chat.open().await;
        for _ in 0..4 {
            session.append_seed_entry("proof.seed", &long("I like pears.", 120)).unwrap();
        }
        chat.answers(summary);
        assert_eq!(ask(&session, "one", "Which fruit?").await, failed(why));
        let _ = chat.sent();
        assert_eq!(summaries(&session), 0, "{why}");
        wait_for(|| chat.provider_errors.load(Ordering::SeqCst) == 1, "the person is told why").await;

        chat.says("They like pears.");
        chat.says("Pears.");
        assert_eq!(ask(&session, "two", "Which fruit then?").await, answered("Pears."), "{why}");
        assert!(chat.sent()[0].contains("I like pears."), "{why}: the next summary reads all of it");
        assert_eq!(summaries(&session), 1);
        session.shutdown().await;
    }
}

/// A turn that grows past the window while it works is shortened between its own requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_turn_is_shortened_between_its_requests() {
    let mut chat = Chat::new(&["one"]);
    chat.tools = Some(Arc::new(|| {
        Box::pin(async move {
            vec![BotExecutionTool {
                name: "look".to_owned(),
                replay: ToolReplay::Safe,
                execute: Arc::new(|_, _, _| Box::pin(async { Ok(long("page", 180)) })),
            }]
        })
    }));
    let session = chat.open().await;
    for call in 0..6 {
        let mut message = make_tool_msg("look", json!({}));
        if let Content::ToolCall(look) = &mut message.content[0] {
            look.id = format!("call-{call}");
        }
        message.usage = Usage::default();
        let sent = Arc::clone(&chat.sent);
        chat.transport.push_stream(Arc::new(move |request, _| {
            let body = serde_json::to_string(&request.messages).unwrap();
            let summary = body.contains("<conversation>");
            sent.lock().unwrap().push(body);
            let message = if summary { make_msg("Pages read.", 0.01, StopReason::Stop) } else { message.clone() };
            Box::pin(async move { Ok(message) })
        }));
    }
    chat.says("Read them all.");
    let outcome = ask(&session, "one", "Read the pages.").await;
    let sent = chat.sent();
    assert_eq!(outcome, answered("Read them all."), "{sent:#?}");
    let shortened = sent.iter().filter(|body| body.contains("<conversation>")).count();
    assert!(shortened > 1, "several requests of one turn were shortened: {shortened}");
    assert_eq!(summaries(&session), shortened);
    session.shutdown().await;
}
