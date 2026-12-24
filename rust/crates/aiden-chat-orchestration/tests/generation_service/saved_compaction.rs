//! Automatic compaction follows the settings a person saved.

use super::*;

/// What one compaction left in the journal: the engine that wrote it and how many messages it kept.
fn checkpoints(entries: &[aiden_agent_runtime::session::SessionEntry]) -> Vec<(Option<String>, usize)> {
    entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            aiden_agent_runtime::session::EntryKind::Compaction { retained_tail, details, .. } => Some((
                details.as_ref().and_then(|d| d.get("engine")).and_then(Value::as_str).map(str::to_owned),
                retained_tail.len(),
            )),
            _ => None,
        })
        .collect()
}

/// A chat of eight ~250-token messages on a model with `window`, whose saved app settings a test
/// can change between turns. Every reply reports 3 500 input tokens.
struct CompactionRig {
    model: FauxModel,
    session: Arc<MemorySession>,
    settings: Arc<Mutex<Value>>,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    _data: tempfile::TempDir,
}

impl CompactionRig {
    async fn new(window: f64, settings: Value) -> Self {
        let answer = |text: &str| {
            let mut answer = text_reply(text);
            answer.usage.input = 3_500.0;
            answer.usage.total_tokens = 3_500.0;
            FauxStep::Reply(answer)
        };
        let model = FauxModel::with_model(
            aiden_agent_testkit::model_with_window(window),
            vec![answer("One."), answer("Two."), answer("Three.")],
        );
        model.set_summaries((0..6).map(|_| reply(&structured_summary("checkpoint"), StopReason::Stop)).collect());
        let session = memory_session("chat-engine");
        for turn in 0..4 {
            let at = TEST_EPOCH_MS as f64 + f64::from(turn) * 10.0;
            let ask = format!("Step {turn}: check the parser. {}", "It drops the last row. ".repeat(44));
            let ask = aiden_agent_core::AgentMessage::user_text(ask, at);
            session.append_message(&ask).await.unwrap();
            let mut earlier = text_reply(&format!("Checked step {turn}. {}", "The loop ends early. ".repeat(47)));
            earlier.timestamp = at + 1.0;
            session.append_message(&aiden_agent_core::AgentMessage::Assistant(earlier)).await.unwrap();
        }
        let sessions = Arc::new(Sessions::default());
        sessions.0.lock().unwrap().insert("chat-engine".to_owned(), session.clone());
        let (tx, events) = mpsc::unbounded_channel();
        let data = tempfile::tempdir().unwrap();
        let settings = Arc::new(Mutex::new(settings));
        let saved = settings.clone();
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(model.clone()),
            models: Arc::new(Models(model.model())),
            tools: Arc::new(Tools(Vec::new())),
            prompts: Arc::new(Prompt),
            approvals: Arc::new(AllowAllTools),
            rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
            limits: Arc::new(FakeLimits::default()),
            usage: None,
            spending: None,
            sessions,
            sink: Arc::new(Sink(tx)),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock(),
            ids: ids(),
        })
        .with_compaction_preferences(Arc::new(move || {
            TurnCompactionPreferences::from_settings(saved.lock().unwrap().as_object().unwrap())
        }));
        Self { model, session, settings, commands: service.start(), events, _data: data }
    }

    fn save(&self, settings: Value) {
        *self.settings.lock().unwrap() = settings;
    }

    /// Runs a turn to its Done and returns every checkpoint the journal then holds.
    async fn turn(&mut self, stream: &str, provider_id: &str) -> Vec<(Option<String>, usize)> {
        let (rtx, rrx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: "chat-engine".to_owned(),
                provider_id: provider_id.to_owned(),
                model: "faux-1".to_owned(),
                thinking_level: None,
                content: JsString::from("next"),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra: Object::new(),
            }),
            reply: Box::new(move |res| {
                rtx.send(res).ok();
            }),
        }));
        rrx.await.unwrap().unwrap();
        loop {
            match self.events.recv().await.unwrap().body {
                GenerationEventBody::Done(_) => break,
                failed @ GenerationEventBody::Error { .. } => panic!("the turn failed: {failed:?}"),
                _ => {}
            }
        }
        checkpoints(&self.session.entries().await.unwrap())
    }
}

/// `settings.compactionEngine: "vcc"` compiles the checkpoint locally: no summary request.
#[tokio::test(start_paused = true)]
async fn automatic_compaction_uses_the_saved_engine() {
    // A short kept tail leaves VCC enough history to shrink.
    let budgets = json!({ "faux/faux-1": { "keepRecentTokens": 300 } });
    let saved = json!({ "compactionModelOverrides": budgets.clone() });
    let mut llm = CompactionRig::new(4_000.0, saved).await;
    let written = llm.turn("s1", "faux").await;
    assert!(!written.is_empty(), "the turn passes the threshold");
    assert!(written.iter().all(|(engine, _)| engine.as_deref() != Some("vcc")), "{written:?}");
    assert!(!llm.model.completions().is_empty(), "the LLM engine asks the model for its summary");

    let saved = json!({ "compactionEngine": "vcc", "compactionModelOverrides": budgets });
    let mut vcc = CompactionRig::new(4_000.0, saved).await;
    let written = vcc.turn("s1", "faux").await;
    assert!(!written.is_empty(), "the turn passes the threshold");
    assert!(written.iter().all(|(engine, _)| engine.as_deref() == Some("vcc")), "{written:?}");
    assert!(vcc.model.completions().is_empty(), "VCC sends no summary request");
}

/// The reply's 3 500 tokens stay under an 8 000 window's default threshold (6 000). Reserving
/// 5 000 for this model moves it to 3 000, from the next turn on.
#[tokio::test(start_paused = true)]
async fn a_saved_reserve_moves_the_trigger_for_the_next_turn() {
    let mut rig = CompactionRig::new(8_000.0, json!({})).await;
    assert_eq!(rig.turn("s1", "faux").await, vec![], "the defaults leave this chat alone");
    let budget = json!({ "reserveTokens": 5_000, "keepRecentTokens": 1_500 });
    rig.save(json!({ "compactionModelOverrides": { "faux/other": budget.clone() } }));
    assert_eq!(rig.turn("s2", "faux").await, vec![], "another model's budget does not apply");
    rig.save(json!({ "compactionModelOverrides": { "faux/faux-1": budget } }));
    assert!(!rig.turn("s3", "faux").await.is_empty(), "the saved reserve applies without a restart");
}

#[tokio::test(start_paused = true)]
async fn a_saved_recent_budget_changes_how_much_stays_verbatim() {
    let mut kept = Vec::new();
    for keep in [300, 1_500] {
        let budget = json!({ "reserveTokens": 5_000, "keepRecentTokens": keep });
        let settings = json!({ "compactionModelOverrides": { "faux/faux-1": budget } });
        let mut rig = CompactionRig::new(8_000.0, settings).await;
        let written = rig.turn("s1", "faux").await;
        kept.push(written.first().expect("a checkpoint").1);
    }
    assert!(kept[0] < kept[1], "a larger recent budget keeps more messages: {kept:?}");
}

/// Hand-edited budgets that do not parse count as unconfigured, as in `getCompactionSettings()`.
#[tokio::test(start_paused = true)]
async fn unreadable_saved_preferences_run_the_turn_on_the_defaults() {
    let broken = json!({
        "compactionEngine": "zip",
        "compactionModelOverrides": { "faux/faux-1": { "reserveTokens": -1 } },
    });
    let mut roomy = CompactionRig::new(8_000.0, broken.clone()).await;
    assert_eq!(roomy.turn("s1", "faux").await, vec![]);
    let mut full = CompactionRig::new(4_000.0, broken).await;
    assert!(!full.turn("s1", "faux").await.is_empty());
    assert!(!full.model.completions().is_empty(), "an unknown engine is the LLM");
}

/// `enabled: piUpgradeCompactionEnabled && !harnessProvider`: an agent harness compacts itself.
#[tokio::test(start_paused = true)]
async fn an_agent_harness_turn_is_never_compacted() {
    let mut rig = CompactionRig::new(4_000.0, json!({ "compactionEngine": "vcc" })).await;
    assert_eq!(rig.turn("s1", "antigravity").await, vec![]);
}

/// `durability.compactionReserveTokens` (llm-client.ts): a configured reserve override flows into
/// the runtime harness's preflight context projection, so compaction runs BEFORE the provider
/// request is sent rather than only after a reply's reported usage comes back.
#[tokio::test(start_paused = true)]
async fn a_saved_reserve_triggers_preflight_compaction_before_the_provider_request() {
    // History is ~2 040 tokens on a 10 000-token window (default preflight input budget is 6 976).
    // Give the reply tiny reported usage (100 tokens) so post-turn compaction never triggers on
    // usage alone — any checkpoint proves preflight projection saw the configured reserve.
    let make_rig = |settings: Value| async move {
        let mut answer = text_reply("Tiny.");
        answer.usage.input = 100.0;
        answer.usage.total_tokens = 100.0;
        let model =
            FauxModel::with_model(aiden_agent_testkit::model_with_window(10_000.0), vec![FauxStep::Reply(answer)]);
        model.set_summaries(vec![reply(&structured_summary("preflight-checkpoint"), StopReason::Stop)]);
        let session = memory_session("chat-engine");
        for turn in 0..4 {
            let at = TEST_EPOCH_MS as f64 + f64::from(turn) * 10.0;
            let ask = format!("Step {turn}: check the parser. {}", "It drops the last row. ".repeat(44));
            session.append_message(&aiden_agent_core::AgentMessage::user_text(ask, at)).await.unwrap();
            let mut earlier = text_reply(&format!("Checked step {turn}. {}", "The loop ends early. ".repeat(47)));
            earlier.timestamp = at + 1.0;
            session.append_message(&aiden_agent_core::AgentMessage::Assistant(earlier)).await.unwrap();
        }
        let sessions = Arc::new(Sessions::default());
        sessions.0.lock().unwrap().insert("chat-engine".to_owned(), session.clone());
        let (tx, events) = mpsc::unbounded_channel();
        let data = tempfile::tempdir().unwrap();
        let settings = Arc::new(Mutex::new(settings));
        let saved = settings.clone();
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(model.clone()),
            models: Arc::new(Models(model.model())),
            tools: Arc::new(Tools(Vec::new())),
            prompts: Arc::new(Prompt),
            approvals: Arc::new(AllowAllTools),
            rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
            limits: Arc::new(FakeLimits::default()),
            usage: None,
            spending: None,
            sessions,
            sink: Arc::new(Sink(tx)),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock(),
            ids: ids(),
        })
        .with_compaction_preferences(Arc::new(move || {
            TurnCompactionPreferences::from_settings(saved.lock().unwrap().as_object().unwrap())
        }));
        CompactionRig { model, session, settings, commands: service.start(), events, _data: data }
    };

    let mut default_rig = make_rig(json!({})).await;
    assert_eq!(default_rig.turn("s1", "faux").await, vec![], "default reserve leaves preflight alone");
    assert!(
        !default_rig.model.requests()[0].iter().any(|m| llm_text(m).contains("preflight-checkpoint")),
        "uncompacted history is sent under default reserve"
    );

    // reserveTokens=8 200 with keepRecentTokens=300 stays unclamped on LLM (input budget = 1 800),
    // below the ~2 040-token history, so preflight compacts before the first provider request.
    let budget = json!({ "reserveTokens": 8_200, "keepRecentTokens": 300 });
    let mut reserved_rig = make_rig(json!({ "compactionModelOverrides": { "faux/faux-1": budget } })).await;
    let written = reserved_rig.turn("s1", "faux").await;
    assert_eq!(written.len(), 1, "preflight wrote one checkpoint: {written:?}");
    let first_request = &reserved_rig.model.requests()[0];
    assert!(
        first_request.iter().any(|m| llm_text(m).contains("preflight-checkpoint")),
        "the first provider request already carries the preflight checkpoint"
    );
}
