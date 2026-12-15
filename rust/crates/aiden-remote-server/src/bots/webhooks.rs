//! The ports behind `POST /hooks/bot-routines/:token` and `POST /hooks/tasks/:token`
//! (`dependencies.botRoutineWebhook` and `dependencies.taskTriggerWebhook`).
//!
//! A link answers with a bare status: no body says whether it exists. The services own the
//! tokens, signatures, content types and call budgets; the router only bounds and reads bodies.

use aiden_remote_host::util::BoxFut;
use aiden_schedule::link_trigger::{LinkAdmission, TaskLinkWebhook, TaskLinkWebhookDeps};

/// `BOT_ROUTINE_WEBHOOK_MAX_BYTES`.
pub const BOT_ROUTINE_WEBHOOK_MAX_BYTES: usize = 16_384;
/// `TASK_TRIGGER_WEBHOOK_MAX_BYTES`.
pub const TASK_TRIGGER_WEBHOOK_MAX_BYTES: usize = 256 * 1024;

/// One call to a Bot routine link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineWebhookCall {
    /// The link token.
    pub token: String,
    /// `content-type`.
    pub content_type: Option<String>,
    /// The raw body.
    pub body: Vec<u8>,
}

/// `dependencies.botRoutineWebhook(call)`.
pub trait BotRoutineWebhook: Send + Sync {
    /// Handles one call and answers with a status.
    fn call(&self, call: BotRoutineWebhookCall) -> BoxFut<'_, u16>;
}

/// `taskTriggerWebhook.admit(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskTriggerAdmission {
    /// The call is refused before its body is read.
    Refused(u16),
    /// The call may send its body.
    Admitted {
        /// The held budget slot, passed back to `deliver` or `too_large`.
        admission: Option<String>,
        /// The header the sender signs in, lower-case.
        signature_header: Option<String>,
    },
}

/// One delivered call to a chat task link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTriggerDelivery {
    /// The link token.
    pub token: String,
    /// The slot `admit` held.
    pub admission: Option<String>,
    /// `content-type`.
    pub content_type: Option<String>,
    /// The signature header's value.
    pub signature: Option<String>,
    /// The raw body.
    pub body: Vec<u8>,
}

/// `dependencies.taskTriggerWebhook`.
pub trait TaskTriggerWebhook: Send + Sync {
    /// Decides a call from its link and content type, before any body is read.
    fn admit<'a>(&'a self, token: &'a str, content_type: Option<&'a str>) -> BoxFut<'a, TaskTriggerAdmission>;
    /// An admitted call's body passed the limit.
    fn too_large<'a>(&'a self, token: &'a str, admission: Option<&'a str>) -> BoxFut<'a, u16>;
    /// Delivers an admitted call.
    fn deliver(&self, delivery: TaskTriggerDelivery) -> BoxFut<'_, u16>;
}

/// The chat task link service (`createTaskLinkWebhook`) as the router's port.
impl<D: TaskLinkWebhookDeps + ?Sized + 'static> TaskTriggerWebhook for TaskLinkWebhook<D> {
    fn admit<'a>(&'a self, token: &'a str, content_type: Option<&'a str>) -> BoxFut<'a, TaskTriggerAdmission> {
        Box::pin(async move {
            match Self::admit(self, token, content_type).await {
                LinkAdmission::Status(status) => TaskTriggerAdmission::Refused(status),
                LinkAdmission::Accepted { admission, signature_header } => {
                    TaskTriggerAdmission::Admitted { admission: Some(admission), signature_header }
                }
            }
        })
    }

    fn too_large<'a>(&'a self, token: &'a str, admission: Option<&'a str>) -> BoxFut<'a, u16> {
        Box::pin(Self::too_large(self, token, admission))
    }

    fn deliver(&self, call: TaskTriggerDelivery) -> BoxFut<'_, u16> {
        Box::pin(async move {
            let TaskTriggerDelivery { token, admission, content_type, signature, body } = call;
            Self::deliver(self, &token, admission.as_deref(), content_type.as_deref(), signature.as_deref(), &body)
                .await
        })
    }
}
