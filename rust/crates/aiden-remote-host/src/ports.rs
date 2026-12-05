//! The host's seams to the rest of Aiden. The remote host never depends on the agent, provider,
//! or limits crates: a desktop or `aiden serve` wires these ports to its own services.
//!
//! [`ChatStorePort`] and [`WorkspacesPort`] have real adapters here (over `aiden-chats` and the
//! `aiden-config` `config.json` store); the run-side ports ([`TurnPort`], [`ModelsPort`],
//! [`UsageReadPort`]) are implemented by the app, with deterministic fakes in [`fakes`].

use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};

use crate::error::{HostError, HostResult};
use crate::streams::StreamService;
use crate::util::BoxFut;

/// Chat persistence, as the remote host reads and appends to it.
pub trait ChatStorePort: Send + Sync {
    /// Index metadata for every listed chat (no transcripts).
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>>;
    /// One chat with its messages, or `None`.
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>>;
}

/// [`ChatStorePort`] over the shared `aiden-chats` store.
pub struct ChatStoreAdapter(pub Arc<aiden_chats::ChatStore>);

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl ChatStorePort for ChatStoreAdapter {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.0.list_summary_metadata().map_err(store_error)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.0.get(chat_id).map_err(store_error)
    }
}

/// A turn the phone asked to start.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRequest {
    /// Owning device.
    pub device_id: String,
    /// Chat.
    pub chat_id: String,
    /// Stream id the phone will follow.
    pub stream_id: String,
    /// Turn id.
    pub turn_id: String,
    /// The user's message text.
    pub text: String,
}

/// Starts and stops generations (the desktop's chat orchestration).
pub trait TurnPort: Send + Sync {
    /// Starts a turn whose events the app publishes through the stream's owner.
    fn start_turn(&self, request: TurnRequest) -> BoxFut<'_, HostResult<()>>;
    /// Stops the generation owned by `owner_document_id`; `false` if none is registered yet.
    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool;
    /// Resolves a tool approval inside the run.
    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner_document_id: &str,
        scope: Option<ApprovalScope>,
    ) -> bool;
}

/// Approval answers, bound to the paired device (`POST /approvals/{id}/respond`,
/// `GET /streams/{id}/approval`).
pub trait ApprovalPort: Send + Sync {
    /// Responds by approval id.
    fn respond<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: ApprovalDecision,
        key: &'a str,
        scope: Option<ApprovalScope>,
    ) -> BoxFut<'a, HostResult<Value>>;
    /// The stream's `{ approval }` view.
    fn view(&self, device_id: &str, stream_id: &str) -> HostResult<Value>;
}

impl ApprovalPort for StreamService {
    fn respond<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: ApprovalDecision,
        key: &'a str,
        scope: Option<ApprovalScope>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(self.respond_approval(device_id, approval_id, decision, key, scope))
    }

    fn view(&self, device_id: &str, stream_id: &str) -> HostResult<Value> {
        self.approval_view(device_id, stream_id)
    }
}

/// The model catalog as the phone may see it (display only: a list price never routes).
pub trait ModelsPort: Send + Sync {
    /// `{ models: [...] }` in the contract's `models` shape.
    fn list(&self) -> HostResult<Value>;
}

/// Read-only workspaces.
pub trait WorkspacesPort: Send + Sync {
    /// Normalized workspaces from `config.json`.
    fn list(&self) -> HostResult<Vec<Value>>;
    /// One workspace.
    fn get(&self, workspace_id: &str) -> HostResult<Option<Value>> {
        Ok(self.list()?.into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id)))
    }
}

/// [`WorkspacesPort`] over the portable `config.json` store.
pub struct ConfigWorkspaces(pub Arc<aiden_config::stores::PortableConfigStores>);

impl WorkspacesPort for ConfigWorkspaces {
    fn list(&self) -> HostResult<Vec<Value>> {
        self.0.list_workspaces().map_err(store_error)
    }
}

/// Usage totals (read-only).
pub trait UsageReadPort: Send + Sync {
    /// The contract's `usage` section.
    fn summary(&self) -> HostResult<Value>;
}

/// A port the host has not wired (`aiden serve` without that surface).
pub fn unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden feature is unavailable.", 404)
}

/// Deterministic fakes for tests and headless hosts.
pub mod fakes {
    use std::sync::Mutex;

    use super::{
        ApprovalDecision, ApprovalScope, Arc, BoxFut, ChatStorePort, HostResult, ModelsPort, Object, TurnPort,
        TurnRequest, UsageReadPort, Value, WorkspacesPort,
    };

    /// In-memory chats in insertion order.
    #[derive(Default)]
    pub struct FakeChats(pub Mutex<Vec<Object>>);

    impl ChatStorePort for FakeChats {
        fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
            let chats = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(chats
                .iter()
                .map(|chat| {
                    let mut meta = chat.clone();
                    meta.remove("messages");
                    meta
                })
                .collect())
        }

        fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
            let chats = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(chats.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id)).cloned())
        }
    }

    /// Records turns, cancels and approvals.
    #[derive(Default)]
    pub struct FakeTurns {
        /// Started turns.
        pub started: Mutex<Vec<TurnRequest>>,
        /// `stream:owner` cancels.
        pub cancelled: Mutex<Vec<String>>,
        /// `approval:decision:scope` answers.
        pub approvals: Mutex<Vec<String>>,
    }

    impl TurnPort for FakeTurns {
        fn start_turn(&self, request: TurnRequest) -> BoxFut<'_, HostResult<()>> {
            self.started.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(request);
            Box::pin(async { Ok(()) })
        }

        fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
            self.cancelled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("{stream_id}:{owner_document_id}"));
            true
        }

        fn approve(
            &self,
            approval_id: &str,
            decision: ApprovalDecision,
            _owner: &str,
            scope: Option<ApprovalScope>,
        ) -> bool {
            let decision = if decision == ApprovalDecision::Allow { "allow" } else { "deny" };
            let scope = match scope {
                Some(ApprovalScope::Chat) => "chat",
                Some(ApprovalScope::Always) => "always",
                _ => "once",
            };
            self.approvals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!("{approval_id}:{decision}:{scope}"));
            true
        }
    }

    /// A fixed JSON value for the catalog, workspaces, or usage ports.
    pub struct Fixed(pub Value);

    impl ModelsPort for Fixed {
        fn list(&self) -> HostResult<Value> {
            Ok(self.0.clone())
        }
    }

    impl UsageReadPort for Fixed {
        fn summary(&self) -> HostResult<Value> {
            Ok(self.0.clone())
        }
    }

    impl WorkspacesPort for Fixed {
        fn list(&self) -> HostResult<Vec<Value>> {
            Ok(self.0.as_array().cloned().unwrap_or_default())
        }
    }

    /// Wires a [`TurnPort`] into stream options' `cancel`/`approve` callbacks.
    pub fn stream_callbacks(
        turns: Arc<dyn TurnPort>,
    ) -> (crate::streams::service::CancelRun, crate::streams::service::ApproveRun) {
        let cancel_turns = Arc::clone(&turns);
        (
            Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
            Arc::new(move |id, decision, owner, scope| turns.approve(id, decision, owner, scope)),
        )
    }
}
