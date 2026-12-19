//! port-of: main/services/design-canvas/design-mode-tool.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_analytics::report::set_analytics_reporter;
use aiden_design_canvas::canvas_tools::design_mode_tool::{
    ChatGenerationOwner, ConsentAbortSignal, ConsentResult, DESIGN_MODE_REASON_CHARS, DesignModeConsent,
    DesignModeTool, DesignModeToolDeps, DesignTurnContext, GenerationOwnerKind, UnsubscribeFn,
    design_mode_tool_allowed, design_mode_tool_definition,
};
use aiden_json::{Object, Value, json};

struct AnalyticsCapture {
    events: Arc<Mutex<Vec<(String, Object)>>>,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl AnalyticsCapture {
    async fn start() -> Self {
        let guard = crate::ANALYTICS_LOCK.lock().await;
        let events = Arc::new(Mutex::new(Vec::<(String, Object)>::new()));
        let sink = Arc::clone(&events);
        set_analytics_reporter(
            Some(Arc::new(move |event, props| {
                sink.lock().unwrap().push((event.to_owned(), props.cloned().unwrap_or_default()));
            })),
            None,
        );
        Self { events, _guard: guard }
    }

    fn events(&self) -> Vec<(String, Object)> {
        self.events.lock().unwrap().clone()
    }
}

impl Drop for AnalyticsCapture {
    fn drop(&mut self) {
        set_analytics_reporter(None, None);
    }
}

#[derive(Clone)]
struct FakeOwner {
    id: u64,
    document_id: String,
    kind: GenerationOwnerKind,
    destroyed: Arc<AtomicBool>,
    sent: Arc<Mutex<Vec<(String, Value)>>>,
    invalidated: Arc<Mutex<Vec<(usize, Option<Box<dyn FnOnce() + Send>>)>>>,
}

impl FakeOwner {
    fn new(id: u64, document_id: &str) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: document_id.to_owned(),
            kind: GenerationOwnerKind::Local,
            destroyed: Arc::new(AtomicBool::new(false)),
            sent: Arc::new(Mutex::new(Vec::new())),
            invalidated: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn remote() -> Arc<Self> {
        Arc::new(Self { kind: GenerationOwnerKind::Remote, ..(*Self::new(7, "doc-a")).clone() })
    }

    fn headless() -> Arc<Self> {
        Self::new(0, "doc-a")
    }

    fn close(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners: Vec<Box<dyn FnOnce() + Send>> = {
            let mut guard = self.invalidated.lock().unwrap();
            guard.drain(..).filter_map(|(_, cb)| cb).collect()
        };
        for cb in listeners {
            cb();
        }
    }

    fn sent(&self) -> Vec<(String, Value)> {
        self.sent.lock().unwrap().clone()
    }

    fn last_consent_request_id(&self) -> String {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(ch, _)| ch == "designCanvas:consent")
            .and_then(|(_, p)| p.get("requestId").and_then(Value::as_str))
            .expect("consent requestId")
            .to_owned()
    }
}

impl ChatGenerationOwner for FakeOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn kind(&self) -> GenerationOwnerKind {
        self.kind
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        self.sent.lock().unwrap().push((channel.to_owned(), payload));
        Ok(())
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> UnsubscribeFn {
        let mut guard = self.invalidated.lock().unwrap();
        let idx = guard.len();
        guard.push((idx, Some(listener)));
        let list = Arc::clone(&self.invalidated);
        Box::new(move || {
            let mut g = list.lock().unwrap();
            if let Some(slot) = g.iter_mut().find(|(i, _)| *i == idx) {
                slot.1 = None;
            }
        })
    }
}

struct FakeToolDeps {
    on: Arc<AtomicBool>,
    asked: Arc<Mutex<Vec<String>>>,
    answer: Arc<Mutex<ConsentResult>>,
    tool_names: Vec<String>,
}

impl DesignModeToolDeps for FakeToolDeps {
    fn is_on<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let on = self.on.load(Ordering::SeqCst);
        Box::pin(async move { on })
    }

    fn request_enter<'a>(
        &'a self,
        reason: String,
        _signal: Option<&'a ConsentAbortSignal>,
    ) -> Pin<Box<dyn Future<Output = ConsentResult> + Send + 'a>> {
        let ans = *self.answer.lock().unwrap();
        self.asked.lock().unwrap().push(reason);
        if ans == ConsentResult::Entered {
            self.on.store(true, Ordering::SeqCst);
        }
        Box::pin(async move { ans })
    }

    fn exit<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        self.on.store(false, Ordering::SeqCst);
        Box::pin(async {})
    }

    fn canvas_tool_names(&self) -> &[String] {
        &self.tool_names
    }
}

/// ts: Enter on the card turns design mode on before Aiden hears entered, and closes the card
#[tokio::test]
async fn enter_turns_design_mode_on_before_aiden_hears_entered_and_closes_card() {
    let capture = AnalyticsCapture::start().await;
    let consent = DesignModeConsent::default();
    let window = FakeOwner::new(7, "doc-a");
    let pending = consent.request("chat-1", "Side by side is easier.", Some(window.clone()), None);
    let req_id = window.last_consent_request_id();
    assert_eq!(
        window.sent()[0].1,
        json!({ "requestId": req_id, "chatId": "chat-1", "reason": "Side by side is easier." })
    );

    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let order_enter = Arc::clone(&order);
    let order_heard = Arc::clone(&order);
    let wait_task = tokio::spawn(async move {
        let res = pending.await;
        order_heard.lock().unwrap().push("tool heard".to_owned());
        res
    });
    let accepted = consent
        .answer(&req_id, "enter", window.as_ref(), |chat_id| async move {
            order_enter.lock().unwrap().push(format!("entered {chat_id}"));
            Ok(())
        })
        .await
        .unwrap();
    assert!(accepted);
    assert_eq!(wait_task.await.unwrap(), ConsentResult::Entered);
    assert_eq!(*order.lock().unwrap(), vec!["entered chat-1", "tool heard"]);
    assert_eq!(
        window.sent().last().cloned(),
        Some(("designCanvas:consentClosed".to_owned(), json!({ "requestId": req_id })))
    );
    let mut expected_props = Object::new();
    expected_props.insert("source".to_owned(), Value::from("aiden"));
    assert_eq!(capture.events(), vec![("design_mode_entered".to_owned(), expected_props)]);
}

/// ts: Not now declines without touching design mode; another window cannot answer
#[tokio::test]
async fn not_now_declines_without_touching_design_mode_and_another_window_cannot_answer() {
    let capture = AnalyticsCapture::start().await;
    let consent = DesignModeConsent::default();
    let window = FakeOwner::new(7, "doc-a");
    let pending = consent.request("chat-1", "Compare three directions.", Some(window.clone()), None);
    let id = window.last_consent_request_id();
    let entered = Arc::new(AtomicBool::new(false));

    let e1 = Arc::clone(&entered);
    assert!(
        !consent
            .answer(&id, "enter", FakeOwner::new(8, "doc-a").as_ref(), |_| async move {
                e1.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap(),
        "a different window"
    );
    let e2 = Arc::clone(&entered);
    assert!(
        !consent
            .answer(&id, "enter", FakeOwner::new(7, "doc-b").as_ref(), |_| async move {
                e2.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap(),
        "the same window after a reload"
    );
    let e3 = Arc::clone(&entered);
    assert!(
        !consent
            .answer(&id, "maybe", window.as_ref(), |_| async move {
                e3.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap()
    );
    let e4 = Arc::clone(&entered);
    assert!(
        consent
            .answer(&id, "decline", window.as_ref(), |_| async move {
                e4.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap()
    );
    assert_eq!(pending.await, ConsentResult::Declined);
    assert!(!entered.load(Ordering::SeqCst));
    let e5 = Arc::clone(&entered);
    assert!(
        !consent
            .answer(&id, "enter", window.as_ref(), |_| async move {
                e5.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap(),
        "a closed card takes no second answer"
    );
    assert_eq!(capture.events(), vec![("design_mode_declined".to_owned(), Object::new())]);
}

/// ts: Not now holds for the rest of the chat, in that chat only, until the person opens design mode themselves
#[tokio::test]
async fn not_now_holds_for_rest_of_chat_until_forget_decline() {
    let _analytics_guard = crate::ANALYTICS_LOCK.lock().await;
    let consent = DesignModeConsent::default();
    let window = FakeOwner::new(7, "doc-a");
    let first = consent.request("chat-1", "Compare.", Some(window.clone()), None);
    let id = window.last_consent_request_id();
    consent.answer(&id, "decline", window.as_ref(), |_| async { Ok(()) }).await.unwrap();
    assert_eq!(first.await, ConsentResult::Declined);

    let cards_before = window.sent().iter().filter(|(ch, _)| ch == "designCanvas:consent").count();
    assert_eq!(consent.request("chat-1", "Next reply.", Some(window.clone()), None).await, ConsentResult::Declined);
    assert_eq!(
        window.sent().iter().filter(|(ch, _)| ch == "designCanvas:consent").count(),
        cards_before,
        "no second card in a chat that said Not now"
    );

    let other = FakeOwner::new(9, "doc-a");
    let elsewhere = consent.request("chat-2", "Another chat.", Some(other.clone()), None);
    assert!(other.sent().iter().any(|(ch, _)| ch == "designCanvas:consent"), "another chat still gets its card");
    other.close();
    assert_eq!(elsewhere.await, ConsentResult::Unavailable);

    consent.forget_decline("chat-1");
    let again = consent.request("chat-1", "After they opened it.", Some(window.clone()), None);
    assert_eq!(window.sent().iter().filter(|(ch, _)| ch == "designCanvas:consent").count(), cards_before + 1);
    window.close();
    assert_eq!(again.await, ConsentResult::Unavailable);
}

/// ts: a card stops waiting when the reply stops, the window closes, or a newer card replaces it
#[tokio::test]
async fn card_stops_waiting_on_abort_close_or_replacement() {
    let _analytics_guard = crate::ANALYTICS_LOCK.lock().await;
    let consent = DesignModeConsent::default();
    let stopped = ConsentAbortSignal::new();
    let a = FakeOwner::new(7, "doc-a");
    let first = consent.request("chat-1", "One.", Some(a.clone()), Some(&stopped));
    stopped.abort();
    assert_eq!(first.await, ConsentResult::Unavailable);
    assert_eq!(a.sent().last().map(|(ch, _)| ch.as_str()), Some("designCanvas:consentClosed"));

    let b = FakeOwner::new(7, "doc-a");
    let second = consent.request("chat-1", "Two.", Some(b.clone()), None);
    b.close();
    assert_eq!(second.await, ConsentResult::Unavailable);

    let c = FakeOwner::new(7, "doc-a");
    let older = consent.request("chat-1", "Old.", Some(c.clone()), None);
    let newer = consent.request("chat-1", "New.", Some(c.clone()), None);
    assert_eq!(older.await, ConsentResult::Unavailable);
    let newer_id = c.last_consent_request_id();
    assert!(consent.answer(&newer_id, "decline", c.as_ref(), |_| async { Ok(()) }).await.unwrap());
    assert_eq!(newer.await, ConsentResult::Declined);
}

/// ts: a card nobody answers times out, and a failed enter tells Aiden it is unavailable
#[tokio::test]
async fn card_timeout_and_failed_enter_report_unavailable() {
    let capture = AnalyticsCapture::start().await;
    let consent = DesignModeConsent::new(10);
    let window = FakeOwner::new(7, "doc-a");
    assert_eq!(consent.request("chat-1", "Wait.", Some(window.clone()), None).await, ConsentResult::Unavailable);

    let again = consent.request("chat-1", "Try.", Some(window.clone()), None);
    let id = window.last_consent_request_id();
    let err = consent
        .answer(&id, "enter", window.as_ref(), |_| async { Err("Design mode needs a project chat.".to_owned()) })
        .await
        .unwrap_err();
    assert!(err.contains("project chat"), "unexpected error: {err}");
    assert_eq!(again.await, ConsentResult::Unavailable);
    assert!(capture.events().is_empty(), "a timeout or a failed enter is neither an entry nor a decline");
}

/// ts: no card is shown to a phone, a paired Mac or a background reply
#[tokio::test]
async fn no_card_for_remote_headless_or_missing_owner() {
    let consent = DesignModeConsent::default();
    assert_eq!(consent.request("c", "r", Some(FakeOwner::remote()), None).await, ConsentResult::Unavailable);
    assert_eq!(consent.request("c", "r", Some(FakeOwner::headless()), None).await, ConsentResult::Unavailable);
    assert_eq!(consent.request("c", "r", None, None).await, ConsentResult::Unavailable);
}

/// ts: design_mode asks only when design mode is off, and leaves without asking
#[tokio::test]
async fn design_mode_asks_only_when_off_and_leaves_without_asking() {
    let on = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool = DesignModeTool::new(FakeToolDeps {
        on: Arc::clone(&on),
        asked: Arc::clone(&asked),
        answer: Arc::new(Mutex::new(ConsentResult::Entered)),
        tool_names: vec![
            "canvas_read".to_owned(),
            "canvas_place_frame".to_owned(),
            "canvas_arrange".to_owned(),
            "canvas_page".to_owned(),
            "canvas_focus".to_owned(),
        ],
    });
    assert_eq!(
        tool.execute(&json!({ "action": "exit", "reason": "done" }), None).await.get("status").and_then(|v| v.as_str()),
        Some("already")
    );
    assert_eq!(
        tool.execute(&json!({ "action": "enter", "reason": "  " }), None).await.get("status").and_then(|v| v.as_str()),
        Some("error")
    );
    let entered =
        tool.execute(&json!({ "action": "enter", "reason": "Compare the three directions side by side." }), None).await;
    assert_eq!(entered.get("status").and_then(|v| v.as_str()), Some("entered"));
    let next = entered.get("next").and_then(|v| v.as_str()).unwrap();
    for name in ["canvas_read", "canvas_place_frame", "canvas_arrange", "canvas_page", "canvas_focus"] {
        assert!(next.contains(name), "expected {name} in {next}");
    }
    assert!(
        !next.contains("canvas_build") && !next.contains("canvas_duplicate"),
        "a tool this turn does not have is not named"
    );
    assert_eq!(
        tool.execute(&json!({ "action": "enter", "reason": "again" }), None)
            .await
            .get("status")
            .and_then(|v| v.as_str()),
        Some("already")
    );
    assert_eq!(*asked.lock().unwrap(), vec!["Compare the three directions side by side."]);
    assert_eq!(
        tool.execute(&json!({ "action": "exit", "reason": "done" }), None).await.get("status").and_then(|v| v.as_str()),
        Some("exited")
    );
    assert!(!on.load(Ordering::SeqCst));
}

/// ts: design_mode says when the canvas opened without its tools, rather than naming tools Aiden will not have
#[tokio::test]
async fn design_mode_says_when_canvas_opened_without_tools() {
    let tool = DesignModeTool::new(FakeToolDeps {
        on: Arc::new(AtomicBool::new(false)),
        asked: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new(ConsentResult::Entered)),
        tool_names: Vec::new(),
    });
    let entered = tool.execute(&json!({ "action": "enter", "reason": "Compare the directions." }), None).await;
    assert_eq!(entered.get("status").and_then(|v| v.as_str()), Some("entered"));
    let next = entered.get("next").and_then(|v| v.as_str()).unwrap();
    assert!(!next.contains("canvas_"));
    assert!(next.contains("not available"));
}

/// ts: design_mode tells Aiden what to do next when the card closes unanswered, as it does after Not now
#[tokio::test]
async fn design_mode_tells_aiden_next_on_unavailable_and_declined() {
    let answer = Arc::new(Mutex::new(ConsentResult::Unavailable));
    let tool = DesignModeTool::new(FakeToolDeps {
        on: Arc::new(AtomicBool::new(false)),
        asked: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::clone(&answer),
        tool_names: vec!["canvas_read".to_owned()],
    });
    let closed = tool.execute(&json!({ "action": "enter", "reason": "Compare the directions." }), None).await;
    assert_eq!(closed.get("status").and_then(|v| v.as_str()), Some("unavailable"));
    let closed_next = closed.get("next").and_then(|v| v.as_str()).unwrap();
    assert!(closed_next.contains("Carry on in the chat"));
    assert!(!closed_next.contains("Not now"), "nobody said no");

    *answer.lock().unwrap() = ConsentResult::Declined;
    let declined = tool.execute(&json!({ "action": "enter", "reason": "Compare the directions." }), None).await;
    assert_eq!(declined.get("status").and_then(|v| v.as_str()), Some("declined"));
    assert!(declined.get("next").and_then(|v| v.as_str()).unwrap().contains("do not ask again"));
}

/// ts: design_mode is offered only in a desktop project chat while inline visuals are automatic
#[test]
fn design_mode_offered_only_in_desktop_project_chat_with_automatic_visuals() {
    let base = DesignTurnContext {
        flag_enabled: true,
        local_renderer: true,
        bot_id: None,
        assistant: false,
        telegram: false,
        has_workspace_folder: true,
    };
    assert!(design_mode_tool_allowed(&base, true, None), "automatic is the default");
    assert!(design_mode_tool_allowed(&base, true, Some("automatic")));
    assert!(!design_mode_tool_allowed(&base, true, Some("on_request")));
    assert!(!design_mode_tool_allowed(&base, true, Some("off")));
    assert!(!design_mode_tool_allowed(&base, false, None), "a feature's own chat");
    assert!(
        !design_mode_tool_allowed(&DesignTurnContext { local_renderer: false, ..base.clone() }, true, None),
        "a phone or paired Mac"
    );
    assert!(!design_mode_tool_allowed(
        &DesignTurnContext { bot_id: Some("bot-1".to_owned()), ..base.clone() },
        true,
        None
    ));
    assert!(!design_mode_tool_allowed(&DesignTurnContext { flag_enabled: false, ..base }, true, None));
}

/// C9: `design_mode` static tool definition matches `design-mode-tool.ts:150-202` byte-for-byte.
#[test]
fn design_mode_tool_definition_matches_ts_schema_and_metadata() {
    let def = design_mode_tool_definition();
    assert_eq!(def.name, "design_mode");
    assert_eq!(def.label, "Design mode");
    assert_eq!(
        def.description,
        "Ask to open design mode when the person wants whole pages, app screens or several design directions to see and compare side by side. It puts an infinite design canvas beside this chat; the person chooses on a card. Leave design mode when the design work is done."
    );
    assert_eq!(def.replay, "never");
    assert_eq!(
        def.on_demand_summary,
        "Ask to open the design canvas; use when the person wants whole pages, app screens or several directions to compare side by side."
    );
    assert_eq!(
        def.parameters,
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "anyOf": [
                        { "const": "enter", "type": "string" },
                        { "const": "exit", "type": "string" }
                    ]
                },
                "reason": {
                    "maxLength": DESIGN_MODE_REASON_CHARS,
                    "description": "One short sentence the person reads on the card, such as why side by side helps.",
                    "type": "string"
                }
            },
            "required": ["action", "reason"]
        })
    );
}

/// C23: reason truncation uses UTF-16 code units matching JS `.slice(0, 200)`.
#[tokio::test]
async fn design_mode_reason_truncates_by_utf16_code_units() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool = DesignModeTool::new(FakeToolDeps {
        on: Arc::new(AtomicBool::new(false)),
        asked: Arc::clone(&asked),
        answer: Arc::new(Mutex::new(ConsentResult::Entered)),
        tool_names: vec!["canvas_read".to_owned()],
    });
    // 120 emoji = 240 UTF-16 code units -> truncated to 200 UTF-16 units = 100 emoji (not 200 chars).
    let long_emoji = "🎨".repeat(120);
    tool.execute(&json!({ "action": "enter", "reason": long_emoji }), None).await;
    let recorded = asked.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].encode_utf16().count(), DESIGN_MODE_REASON_CHARS);
    assert_eq!(recorded[0].chars().count(), 100);
}
