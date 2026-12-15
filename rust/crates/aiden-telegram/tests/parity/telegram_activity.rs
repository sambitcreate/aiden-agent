//! port-of: main/services/telegram/telegram-activity.test.ts

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_telegram::activity::{TelegramActivityEvent, TelegramActivityOptions, TelegramActivityProjector};
use aiden_telegram::bot_api::{
    TelegramApiError, TelegramApiResponse, TelegramBotApi, TelegramDeadline, TelegramRequestOptions, TelegramTransport,
};
use aiden_telegram::types::{TelegramActivityLevel, TelegramRenderingMode};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

#[derive(Default)]
struct RecordingTransport {
    calls: Mutex<Vec<(String, Map<String, Value>)>>,
}

#[async_trait]
impl TelegramTransport for RecordingTransport {
    async fn call(
        &self,
        method: &str,
        body: Map<String, Value>,
        _options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        let mut calls = self.calls.lock().unwrap();
        calls.push((method.to_owned(), body));
        let idx = calls.len() as i64;
        let result = match method {
            "sendRichMessageDraft" => json!(true),
            _ => json!({ "message_id": idx, "chat": { "id": 7, "type": "private" }, "date": 0 }),
        };
        Ok(TelegramApiResponse {
            ok: true,
            result: Some(result),
            description: None,
            error_code: None,
            parameters: None,
        })
    }
}

/// ts: rich activity uses a safe native draft and lets the final reply complete it
#[tokio::test]
async fn rich_activity_uses_safe_native_draft() {
    let transport = Arc::new(RecordingTransport::default());
    let api = TelegramBotApi::new(transport.clone(), None, None);
    let projector = TelegramActivityProjector::new(TelegramActivityOptions {
        api,
        chat_id: 7,
        thread_id: Some(11),
        draft_previews: true,
        verbosity: TelegramActivityLevel::Quiet,
        rendering: TelegramRenderingMode::Rich,
        now: Arc::new(|| 1_000),
        sleep: None,
    });
    projector.observe(TelegramActivityEvent::Delta("Working\n<!-- telegram_attach path=\"secret.pdf\" -->".into()));
    projector.settle().await;
    let calls = transport.calls.lock().unwrap();
    let drafts: Vec<_> = calls.iter().filter(|(m, _)| m == "sendRichMessageDraft").collect();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].1["rich_message"]["markdown"], "Working");
    assert_eq!(drafts[0].1["message_thread_id"], 11);
}

/// ts: rich activity holds an unfinished Markdown span until it closes
#[tokio::test]
async fn rich_activity_holds_unfinished_markdown_span_until_it_closes() {
    let transport = Arc::new(RecordingTransport::default());
    let api = TelegramBotApi::new(transport.clone(), None, None);
    let clock = Arc::new(AtomicI64::new(0));
    let clock_fn = Arc::clone(&clock);
    let projector = TelegramActivityProjector::new(TelegramActivityOptions {
        api,
        chat_id: 9,
        thread_id: None,
        draft_previews: true,
        verbosity: TelegramActivityLevel::Quiet,
        rendering: TelegramRenderingMode::Rich,
        now: Arc::new(move || clock_fn.fetch_add(1_000, Ordering::SeqCst) + 1_000),
        sleep: None,
    });

    projector.observe(TelegramActivityEvent::Delta("Starting **unfinished".into()));
    flush().await;
    {
        let calls = transport.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["rich_message"]["markdown"], "Starting");
    }

    projector.observe(TelegramActivityEvent::Delta("**".into()));
    projector.settle().await;
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].1["rich_message"]["markdown"], "Starting **unfinished**");
}

/// ts: thinking and tool activity remain inside the Telegram thread
#[tokio::test]
async fn thinking_and_tool_activity_remain_inside_telegram_thread() {
    let transport = Arc::new(RecordingTransport::default());
    let api = TelegramBotApi::new(transport.clone(), None, None);
    let projector = TelegramActivityProjector::new(TelegramActivityOptions {
        api,
        chat_id: 7,
        thread_id: Some(11),
        draft_previews: false,
        verbosity: TelegramActivityLevel::Verbose,
        rendering: TelegramRenderingMode::Html,
        now: Arc::new(|| 1_000),
        sleep: None,
    });
    projector.observe(TelegramActivityEvent::ReasoningDelta("reason".into()));
    projector.observe(TelegramActivityEvent::Tool { tool_name: "read_file".into(), phase: "result".into() });
    projector.settle().await;

    let calls = transport.calls.lock().unwrap();
    let messages: Vec<_> = calls.iter().filter(|(m, _)| m == "sendMessage").collect();
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().all(|(_, b)| b["message_thread_id"] == 11));
}

/// The mocked `setTimeout` and `Date`: time passes only through [`MockTimers::tick`].
struct MockTimers {
    now: AtomicI64,
    ticked: Notify,
}

impl MockTimers {
    fn sleep(self: &Arc<Self>) -> TelegramDeadline {
        let timers = Arc::clone(self);
        Arc::new(move |ms| {
            let timers = Arc::clone(&timers);
            let due = timers.now.load(Ordering::SeqCst) + ms as i64;
            Box::pin(async move {
                loop {
                    let ticked = timers.ticked.notified();
                    tokio::pin!(ticked);
                    ticked.as_mut().enable();
                    if timers.now.load(Ordering::SeqCst) >= due {
                        return;
                    }
                    ticked.await;
                }
            })
        })
    }

    async fn tick(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
        self.ticked.notify_waiters();
        flush().await;
    }
}

/// Let every ready task run (`setImmediate`): the runtime here has one thread and no real I/O.
async fn flush() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// ts: streamed reasoning sends at most one thinking update per interval, always with the latest text
#[tokio::test]
async fn streamed_reasoning_sends_at_most_one_thinking_update_per_interval() {
    let transport = Arc::new(RecordingTransport::default());
    let timers = Arc::new(MockTimers { now: AtomicI64::new(10_000), ticked: Notify::new() });
    let clock = Arc::clone(&timers);
    let projector = TelegramActivityProjector::new(TelegramActivityOptions {
        api: TelegramBotApi::new(transport.clone(), None, None),
        chat_id: 7,
        thread_id: None,
        draft_previews: false,
        verbosity: TelegramActivityLevel::Thinking,
        rendering: TelegramRenderingMode::Html,
        now: Arc::new(move || clock.now.load(Ordering::SeqCst)),
        sleep: Some(timers.sleep()),
    });
    let texts = |method: &str| -> Vec<String> {
        let calls = transport.calls.lock().unwrap();
        calls.iter().filter(|(m, _)| m == method).map(|(_, b)| b["text"].as_str().unwrap().to_owned()).collect()
    };

    projector.observe(TelegramActivityEvent::ReasoningDelta("Step 1.".into()));
    flush().await;
    assert_eq!(texts("sendMessage").len(), 1, "the first thought appears immediately");

    // Forty deltas inside one window collapse into a single edit.
    for index in 2..=41 {
        timers.tick(20).await;
        projector.observe(TelegramActivityEvent::ReasoningDelta(format!(" Step {index}.")));
        flush().await;
    }
    assert_eq!(texts("editMessageText").len(), 0, "no edit before the interval elapses");
    timers.tick(900).await;
    let edits = texts("editMessageText");
    assert_eq!(edits.len(), 1);
    assert!(edits[0].ends_with("Step 41.</blockquote>"));

    // Whitespace-only reasoning renders the same text, so no edit is sent.
    projector.observe(TelegramActivityEvent::ReasoningDelta("   ".into()));
    timers.tick(900).await;
    assert_eq!(texts("editMessageText").len(), 1);

    // A trailing change is flushed when the turn settles, without waiting for the timer.
    projector.observe(TelegramActivityEvent::ReasoningDelta(" Done.".into()));
    projector.settle().await;
    let edits = texts("editMessageText");
    assert_eq!(edits.len(), 2);
    assert!(edits[1].ends_with("Done.</blockquote>"));
    timers.tick(5_000).await;
    assert_eq!(texts("sendMessage").len() + texts("editMessageText").len(), 3);
}

/// rust-only: events observed on threads outside the runtime are delivered in the order they came
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_activity_keeps_its_order_from_any_thread() {
    let transport = Arc::new(RecordingTransport::default());
    let projector = TelegramActivityProjector::new(TelegramActivityOptions {
        api: TelegramBotApi::new(transport.clone(), None, None),
        chat_id: 7,
        thread_id: None,
        draft_previews: false,
        verbosity: TelegramActivityLevel::Tools,
        rendering: TelegramRenderingMode::Html,
        now: Arc::new(|| 1_000),
        sleep: None,
    });
    let observer = projector.clone();
    std::thread::spawn(move || {
        for index in 0..200 {
            observer.observe(TelegramActivityEvent::Tool {
                tool_name: format!("read_file-{index}"),
                phase: "result".into(),
            });
        }
    })
    .join()
    .unwrap();
    projector.settle().await;
    let calls = transport.calls.lock().unwrap();
    let texts: Vec<&str> = calls.iter().map(|(_, body)| body["text"].as_str().unwrap()).collect();
    let expected: Vec<String> =
        (0..200).map(|index| format!("✅ <b>Read File {index}</b>: <code>result</code>")).collect();
    assert_eq!(texts, expected);
}
