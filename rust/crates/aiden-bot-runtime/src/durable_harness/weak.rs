//! Weak handles to a Bot's open session.
//!
//! The registry owns an extension's hooks and tools, and through them the extension and the services
//! behind it. What those keep of the registry or its conversation is weak: strong handles back would
//! keep the session file open after the Bot's harness closed.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

use super::{
    AfterTurnHook, AnswerHook, BeforeRequestHook, BeforeToolCallHook, ConversationInner, DurableConversation,
    DurableExtension, DurableRegistry, DurableSection, DurableTool, ToolExecutionApi, ToolExecutionResult,
};
use crate::error::BotSignal;

/// A [`DurableToolExecute`](super::DurableToolExecute) that does not keep it.
pub(crate) type WeakToolExecute = Weak<
    dyn Fn(
            Value,
            ToolExecutionApi,
            BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<ToolExecutionResult, String>> + Send>>
        + Send
        + Sync,
>;

/// A [`DurableRegistry`] that does not keep it.
pub(crate) struct WeakDurableRegistry {
    tools: Weak<Mutex<HashMap<String, DurableTool>>>,
    extensions: Weak<Mutex<Vec<DurableExtension>>>,
    sections: Weak<Mutex<Vec<DurableSection>>>,
    before_request_hooks: Weak<Mutex<Vec<BeforeRequestHook>>>,
    before_tool_call_hooks: Weak<Mutex<Vec<BeforeToolCallHook>>>,
    answer_hooks: Weak<Mutex<Vec<AnswerHook>>>,
    after_turn_hooks: Weak<Mutex<Vec<AfterTurnHook>>>,
}

impl DurableRegistry {
    pub(crate) fn downgrade(&self) -> WeakDurableRegistry {
        WeakDurableRegistry {
            tools: Arc::downgrade(&self.tools),
            extensions: Arc::downgrade(&self.extensions),
            sections: Arc::downgrade(&self.sections),
            before_request_hooks: Arc::downgrade(&self.before_request_hooks),
            before_tool_call_hooks: Arc::downgrade(&self.before_tool_call_hooks),
            answer_hooks: Arc::downgrade(&self.answer_hooks),
            after_turn_hooks: Arc::downgrade(&self.after_turn_hooks),
        }
    }
}

impl WeakDurableRegistry {
    /// The registry, while its harness is open.
    pub(crate) fn upgrade(&self) -> Option<DurableRegistry> {
        Some(DurableRegistry {
            tools: self.tools.upgrade()?,
            extensions: self.extensions.upgrade()?,
            sections: self.sections.upgrade()?,
            before_request_hooks: self.before_request_hooks.upgrade()?,
            before_tool_call_hooks: self.before_tool_call_hooks.upgrade()?,
            answer_hooks: self.answer_hooks.upgrade()?,
            after_turn_hooks: self.after_turn_hooks.upgrade()?,
        })
    }

    /// [`DurableRegistry::replace_extension`]; there is nothing to replace once the harness closed.
    pub(crate) fn replace_extension(&self, extension: DurableExtension) {
        if let Some(registry) = self.upgrade() {
            registry.replace_extension(extension);
        }
    }
}

/// A [`DurableConversation`] that does not keep it.
pub(crate) struct WeakDurableConversation(Weak<ConversationInner>);

impl DurableConversation {
    pub(crate) fn downgrade(&self) -> WeakDurableConversation {
        WeakDurableConversation(Arc::downgrade(&self.inner))
    }
}

impl WeakDurableConversation {
    /// The conversation, while its harness is open.
    pub(crate) fn upgrade(&self) -> Option<DurableConversation> {
        self.0.upgrade().map(|inner| DurableConversation { inner })
    }
}
