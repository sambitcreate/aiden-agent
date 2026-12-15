//! port-of: main/services/gemini-live/live-tool-providers.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_live::gemini_live::live_tool_providers::{
    LiveToolProviderFactory, LiveToolProviderFactoryFuture, prepare_live_tool_providers,
};
use aiden_live::gemini_live::live_tools::{
    LiveRendererToolBroker, LiveToolCall, LiveToolContext, LiveToolDeclaration, LiveToolFuture, LiveToolPrepareInput,
    LiveToolProvider, LiveToolResponse,
};
use aiden_live::signal::{AbortController, AbortSignal};

fn input(signal: AbortSignal) -> LiveToolPrepareInput {
    LiveToolPrepareInput {
        session_id: "s1".to_owned(),
        signal,
        renderer: LiveRendererToolBroker::with_defaults("s1", |_| Ok(())),
    }
}

struct StubProvider {
    name: String,
    closed: Arc<Mutex<Vec<String>>>,
}

impl LiveToolProvider for StubProvider {
    fn declarations(&self) -> Vec<LiveToolDeclaration> {
        vec![LiveToolDeclaration {
            name: self.name.clone(),
            description: self.name.clone(),
            parameters: None,
            behavior: None,
        }]
    }

    fn handle(
        &self,
        _call: LiveToolCall,
        _context: LiveToolContext,
    ) -> LiveToolFuture<Result<LiveToolResponse, String>> {
        Box::pin(async { Ok(Value::from(json!({ "ok": true }))) })
    }

    fn close(&self) {
        self.closed.lock().unwrap().push(self.name.clone());
    }
}

fn provider(name: &str, closed: Arc<Mutex<Vec<String>>>) -> Arc<dyn LiveToolProvider> {
    Arc::new(StubProvider { name: name.to_owned(), closed })
}

/// ts: a feature whose switch is off or whose setup fails leaves only its own tools out
#[tokio::test]
async fn a_feature_whose_switch_is_off_or_whose_setup_fails_leaves_only_its_own_tools_out() {
    let closed = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::clone(&closed);
    let c2 = Arc::clone(&closed);
    let factories: Vec<LiveToolProviderFactory> = vec![
        Arc::new(move |_, _| {
            let p = provider("read_open_chat", Arc::clone(&c1));
            Box::pin(async move { Ok(Some(p)) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(|_, _| Box::pin(async { Ok(None) }) as LiveToolProviderFactoryFuture),
        Arc::new(|_, _| Box::pin(async { Err("setup failed".to_owned()) }) as LiveToolProviderFactoryFuture),
        Arc::new(move |_, settings| {
            let off = settings.get("aidenLiveAppControl").and_then(Value::as_bool) == Some(false);
            let p = if off { None } else { Some(provider("look_at_aiden", Arc::clone(&c2))) };
            Box::pin(async move { Ok(p) }) as LiveToolProviderFactoryFuture
        }),
    ];
    let providers =
        prepare_live_tool_providers(&input(AbortController::new().signal()), &Object::new(), &factories).await;
    let names: Vec<String> = providers.iter().map(|entry| entry.declarations()[0].name.clone()).collect();
    assert_eq!(names, vec!["read_open_chat", "look_at_aiden"]);
}

/// ts: a start cancelled while tools are prepared closes what was built and returns none
#[tokio::test]
async fn a_start_cancelled_while_tools_are_prepared_closes_what_was_built_and_returns_none() {
    let abort = Arc::new(AbortController::new());
    let closed = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::clone(&closed);
    let c2 = Arc::clone(&closed);
    let c3 = Arc::clone(&closed);
    let abort_in_factory = Arc::clone(&abort);
    let factories: Vec<LiveToolProviderFactory> = vec![
        Arc::new(move |_, _| {
            let p = provider("read_open_chat", Arc::clone(&c1));
            Box::pin(async move { Ok(Some(p)) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(move |_, _| {
            abort_in_factory.abort();
            let p = provider("end_session", Arc::clone(&c2));
            Box::pin(async move { Ok(Some(p)) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(move |_, _| {
            let p = provider("look_at_aiden", Arc::clone(&c3));
            Box::pin(async move { Ok(Some(p)) }) as LiveToolProviderFactoryFuture
        }),
    ];
    let providers = prepare_live_tool_providers(&input(abort.signal()), &Object::new(), &factories).await;
    assert!(providers.is_empty());
    assert_eq!(*closed.lock().unwrap(), vec!["read_open_chat", "end_session"]);
}
