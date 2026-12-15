//! port of `main/services/gemini-live/end-session-tool.ts`

use std::sync::{Arc, Mutex};

use aiden_json::Object;

use crate::gemini_live::live_tools::{
    LiveRendererToolRequestOptions, LiveToolCall, LiveToolContext, LiveToolDeclaration, LiveToolFuture,
    LiveToolPrepareInput, LiveToolProvider, LiveToolResponse,
};
use crate::signal::AbortController;

/// The Live tool that ends the conversation when the user says goodbye.
pub const LIVE_END_SESSION_TOOL: &str = "end_session";
const INSTRUCTION: &str = "Call end_session only when the user clearly wants to end this conversation, for example by saying goodbye, bye, that's all or stop listening. Say one short goodbye first, then call it. Never call it for a pause, a question or thanks in the middle of a task.";

struct EndSessionProvider {
    renderer: crate::gemini_live::live_tools::LiveRendererToolBroker,
    pending: Arc<Mutex<Vec<Arc<AbortController>>>>,
}

impl LiveToolProvider for EndSessionProvider {
    fn declarations(&self) -> Vec<LiveToolDeclaration> {
        vec![LiveToolDeclaration {
            name: LIVE_END_SESSION_TOOL.to_owned(),
            description: "Ends this Live conversation after your goodbye has played. Use only when the user clearly wants to stop talking.".to_owned(),
            parameters: Some(aiden_json::Value::from(serde_json::json!({
                "type": "object", "properties": {}, "additionalProperties": false
            }))),
            behavior: Some("NON_BLOCKING".to_owned()),
        }]
    }

    fn instructions(&self) -> Vec<String> {
        vec![INSTRUCTION.to_owned()]
    }

    fn handle(
        &self,
        _call: LiveToolCall,
        context: LiveToolContext,
    ) -> LiveToolFuture<Result<LiveToolResponse, String>> {
        let renderer = self.renderer.clone();
        let abort = Arc::new(AbortController::new());
        let signal = abort.signal();
        if context.signal.is_aborted() {
            abort.abort();
        } else {
            let abort_clone = Arc::clone(&abort);
            context.signal.on_abort(move || abort_clone.abort());
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&abort));
        let pending = Arc::clone(&self.pending);
        let abort_id = Arc::as_ptr(&abort) as usize;
        Box::pin(async move {
            let result = renderer
                .request(LIVE_END_SESSION_TOOL, Object::new(), Some(signal), LiveRendererToolRequestOptions::default())
                .await;
            pending.lock().unwrap_or_else(|e| e.into_inner()).retain(|entry| Arc::as_ptr(entry) as usize != abort_id);
            Ok(result)
        })
    }

    fn interrupt(&self) {
        for abort in self.pending.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            abort.abort();
        }
    }

    fn close(&self) {
        self.interrupt();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// The `end_session` Live tool provider.
pub fn create_end_session_tool_provider(input: &LiveToolPrepareInput) -> Arc<dyn LiveToolProvider> {
    Arc::new(EndSessionProvider { renderer: input.renderer.clone(), pending: Arc::new(Mutex::new(Vec::new())) })
}
