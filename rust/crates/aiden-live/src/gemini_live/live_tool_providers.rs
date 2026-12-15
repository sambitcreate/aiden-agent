//! Ported from main/services/gemini-live/live-tool-providers.test.ts (implementation: `main/services/gemini-live/live-tool-providers.ts`)

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_json::Object;

use crate::gemini_live::live_tools::{LiveToolPrepareInput, LiveToolProvider};

/// Boxed factory result.
pub type LiveToolProviderFactoryFuture =
    Pin<Box<dyn Future<Output = Result<Option<Arc<dyn LiveToolProvider>>, String>> + Send>>;

/// Builds one group of Aiden Live tools for a starting session.
pub type LiveToolProviderFactory =
    Arc<dyn Fn(&LiveToolPrepareInput, &Object) -> LiveToolProviderFactoryFuture + Send + Sync>;

/// Every Live tool group, in declaration order.
pub fn live_tool_provider_factories() -> Vec<LiveToolProviderFactory> {
    vec![
        Arc::new(|input: &LiveToolPrepareInput, _settings: &Object| {
            let provider = crate::gemini_live::end_session_tool::create_end_session_tool_provider(input);
            Box::pin(async move { Ok(Some(provider)) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(|input: &LiveToolPrepareInput, settings: &Object| {
            let provider = crate::gemini_live::app_control::provider::aiden_app_control_tool_factory(
                input,
                settings,
                &std::collections::HashMap::new(),
            );
            Box::pin(async move { Ok(provider) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(|input: &LiveToolPrepareInput, settings: &Object| {
            let provider = crate::gemini_live::live_chat_tools_main::live_chat_tool_provider_factory(
                input,
                settings,
                &std::collections::HashMap::new(),
            );
            Box::pin(async move { Ok(provider) }) as LiveToolProviderFactoryFuture
        }),
    ]
}

/// Runs the factories; a factory that throws leaves its own tools out.
pub async fn prepare_live_tool_providers(
    input: &LiveToolPrepareInput,
    settings: &Object,
    factories: &[LiveToolProviderFactory],
) -> Vec<Arc<dyn LiveToolProvider>> {
    let mut providers = Vec::new();
    for factory in factories {
        if input.signal.is_aborted() {
            break;
        }
        if let Ok(Some(provider)) = factory(input, settings).await {
            providers.push(provider);
        }
    }
    if input.signal.is_aborted() {
        for provider in &providers {
            provider.close();
        }
        return Vec::new();
    }
    providers
}
