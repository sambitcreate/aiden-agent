//! What a Bot of `aiden serve` may still spend while a long chat is shortened.

use std::collections::HashMap;

use aiden_bot_runtime::durable_harness::EntryScanOrder;
use aiden_bot_runtime::harness_host::{BotModelRuntime, BotModelSpec, BotModelStream, create_bot_runtime_models};
use aiden_bot_runtime::model_requests::recovery::BotModelCompaction;

use super::*;

/// Answers each request, and keeps what it was asked.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

impl Asked {
    fn summaries(&self) -> usize {
        self.0.lock().unwrap().iter().filter(|body| body.contains("<conversation>")).count()
    }
}

struct AskedStream(Arc<Asked>);

impl BotModelStream for AskedStream {
    fn generate(
        &self,
        _: &SessionSlot,
        _: &BotModelSpec,
        request: DurableModelRequest,
        _: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.0.0.lock().unwrap().push(serde_json::to_string(&request.messages).unwrap());
        Box::pin(async { Ok(faux_text("Noted.")) })
    }
}

/// rust-only: the summary of a long chat takes several requests, and the limit is asked before each. When
/// it is reached between two, no more is asked for and the chat stays whole
#[tokio::test]
async fn a_spending_limit_reached_within_a_summary_stops_it() {
    let asked = Arc::new(Asked::default());
    let allowed = Arc::new(AtomicUsize::new(1));
    let runtime_models = create_bot_runtime_models();
    runtime_models.register(
        "bot-long",
        BotModelRuntime {
            model: BotModelSpec::new("faux", "faux-model", HashMap::new()),
            stream: Arc::new(AskedStream(Arc::clone(&asked))),
            compaction: Some(BotModelCompaction {
                context_window: 12_000,
                before_compact: Arc::new(|_| Box::pin(async { Ok(None) })),
                may_ask: {
                    let allowed = Arc::clone(&allowed);
                    Arc::new(move |_| {
                        let left = allowed.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1));
                        left.map(drop).map_err(|_| "The limit is reached.".to_owned())
                    })
                },
            }),
        },
    );
    let profile = tempfile::tempdir().unwrap();
    let host = match create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(move |slot| runtime_models.models_for(slot)),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    })
    .unwrap()
    {
        BotHarnessHostCreateResult::Host(host) => host,
        BotHarnessHostCreateResult::Unavailable { .. } => panic!("profile lock should be free"),
    };
    let conversation = host.open("bot-long").await.unwrap().conversation;
    conversation.configure(faux_ref()).unwrap();
    let say = async |text: String| {
        let settled = conversation.submit(SubmitInput::input(text)).await.unwrap().wait().await.unwrap();
        assert_eq!(settled.status, "done");
    };
    let shortened = || {
        let entries = conversation.entries(EntryScanOrder::Ascending, 100, None).unwrap().items;
        entries.iter().filter(|entry| entry.kind == "pi.compaction").count()
    };
    say(format!("First. {}", "word ".repeat(9_000))).await;
    assert_eq!(asked.summaries(), 0);
    say(format!("Second. {}", "word ".repeat(4_000))).await;
    assert_eq!((asked.summaries(), shortened()), (1, 0));
    assert!(asked.0.lock().unwrap().last().unwrap().contains("Second."), "the message itself is asked");

    allowed.store(100, Ordering::SeqCst);
    say("Third.".to_owned()).await;
    assert!(asked.summaries() > 2, "a whole summary takes more than one request");
    assert_eq!(shortened(), 1);
    host.shutdown().await.unwrap();
}
