//! port-of: main/services/subagents/subagent-control-ipc-core.test.ts
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::control_ipc::{
    ControlChatRecord, RendererDocumentOwner, SubagentControlDocumentScopeV2, SubagentControlIpcDependenciesV2,
    SubagentManagementResultV2, manage_subagent_for_document_v2,
};
use aiden_subagents::management_v2::SubagentManagementRequestV2;
use serde_json::json;

struct TestOwner {
    doc_id: String,
    destroyed: Arc<AtomicBool>,
}

impl RendererDocumentOwner for TestOwner {
    fn document_id(&self) -> &str {
        &self.doc_id
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

struct RecordingDeps {
    chat: Option<ControlChatRecord>,
    received: Arc<Mutex<Option<(SubagentControlDocumentScopeV2, SubagentManagementRequestV2)>>>,
    result: SubagentManagementResultV2,
    destroy_on_get_chat: Option<Arc<AtomicBool>>,
    executes: Arc<AtomicUsize>,
}

impl SubagentControlIpcDependenciesV2 for RecordingDeps {
    fn get_chat(
        &self,
        _chat_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Option<ControlChatRecord>, String>> + Send>> {
        if let Some(ref flag) = self.destroy_on_get_chat {
            flag.store(true, Ordering::SeqCst);
        }
        let chat = self.chat.clone();
        Box::pin(async move { Ok(chat) })
    }

    fn execute(
        &self,
        scope: SubagentControlDocumentScopeV2,
        request: SubagentManagementRequestV2,
    ) -> Pin<Box<dyn Future<Output = Result<SubagentManagementResultV2, String>> + Send>> {
        self.executes.fetch_add(1, Ordering::SeqCst);
        *self.received.lock().unwrap() = Some((scope, request));
        let res = self.result.clone();
        Box::pin(async move { Ok(res) })
    }
}

/// ts: IPC control resolves workspace and document in main without renderer authority
#[tokio::test]
async fn ipc_control_resolves_workspace_and_document_in_main_without_renderer_authority() {
    let owner = TestOwner { doc_id: "document-one".to_owned(), destroyed: Arc::new(AtomicBool::new(false)) };
    let received = Arc::new(Mutex::new(None));
    let expected_res = SubagentManagementResultV2 { ok: true, message: None, run: Some(json!({})), runs: None };
    let deps = RecordingDeps {
        chat: Some(ControlChatRecord { id: "chat-one".to_owned(), workspace_id: Some("workspace-one".to_owned()) }),
        received: Arc::clone(&received),
        result: expected_res.clone(),
        destroy_on_get_chat: None,
        executes: Arc::new(AtomicUsize::new(0)),
    };

    let got = manage_subagent_for_document_v2(
        &owner,
        &json!("chat-one"),
        &json!({ "version": 2, "action": "status", "runId": "run-one" }),
        &deps,
    )
    .await
    .expect("ipc manage");
    assert_eq!(got, expected_res);
    let (scope, req) = received.lock().unwrap().clone().expect("recorded");
    assert_eq!(
        scope,
        SubagentControlDocumentScopeV2 {
            chat_id: "chat-one".to_owned(),
            workspace_id: "workspace-one".to_owned(),
            owner_document_id: "document-one".to_owned(),
        }
    );
    assert_eq!(req, SubagentManagementRequestV2::Status { version: 2, run_id: "run-one".to_owned() });
}

/// ts: IPC control rejects malformed input and invalidated documents
#[tokio::test]
async fn ipc_control_rejects_malformed_input_and_invalidated_documents() {
    let destroyed = Arc::new(AtomicBool::new(false));
    let executes = Arc::new(AtomicUsize::new(0));
    let owner = TestOwner { doc_id: "document-one".to_owned(), destroyed: Arc::clone(&destroyed) };
    let deps = RecordingDeps {
        chat: Some(ControlChatRecord { id: "chat-one".to_owned(), workspace_id: None }),
        received: Arc::new(Mutex::new(None)),
        result: SubagentManagementResultV2 { ok: true, message: None, run: None, runs: None },
        destroy_on_get_chat: Some(Arc::clone(&destroyed)),
        executes: Arc::clone(&executes),
    };

    let err = manage_subagent_for_document_v2(
        &owner,
        &json!("chat-one"),
        &json!({ "version": 2, "action": "status", "runId": "run-one" }),
        &deps,
    )
    .await
    .unwrap_err();
    assert!(err.contains("no longer active"), "got: {err}");
    assert_eq!(executes.load(Ordering::SeqCst), 0);

    let fresh_owner = TestOwner { doc_id: "document-one".to_owned(), destroyed: Arc::new(AtomicBool::new(false)) };
    let bad_chat_err = manage_subagent_for_document_v2(
        &fresh_owner,
        &json!("bad chat"),
        &json!({ "version": 2, "action": "status", "runId": "run-one" }),
        &deps,
    )
    .await
    .unwrap_err();
    assert!(bad_chat_err.contains("Invalid subagent control chat"), "got: {bad_chat_err}");
}
