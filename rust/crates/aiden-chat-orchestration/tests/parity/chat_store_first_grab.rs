//! port-of: main/services/chat-store-core.test.ts

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::admission::{ChatTurnAdmission, ChatTurnAdmissionOptions, PreparedSkillInvocation};
use aiden_chat_orchestration::first_message_commit::{
    FirstMessageCommitDeps, FirstMessageCommitter, FirstMessageSkillRequest, FirstMessageWorkspace,
};
use aiden_chat_orchestration::parse::parse_chat_first_message;
use aiden_chat_orchestration::renderer_mutations::RendererDocumentOwner;
use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_chats::{ChatStore, ChatStoreOptions};
use aiden_json::{Object, Value, json};
use aiden_shared::browser_element_grab::{
    GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementContextV1, GrabbedElementFramework,
    grabbed_element_thumbnail_id,
};

const GRAB_TINY_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const GRAB_TINY_PNG_BYTES: f64 = 70.0;

struct GrabCommitDeps {
    store: ChatStore,
    admission: ChatTurnAdmission,
    workspaces: Arc<WorkspaceOperationRegistry>,
    sent: Arc<Mutex<Vec<(String, Object)>>>,
}

impl FirstMessageCommitDeps for GrabCommitDeps {
    fn store(&self) -> &ChatStore {
        &self.store
    }

    fn admission(&self) -> &ChatTurnAdmission {
        &self.admission
    }

    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.workspaces
    }

    fn get_workspace(&self, _workspace_id: &str) -> Result<Option<FirstMessageWorkspace>, String> {
        Ok(Some(FirstMessageWorkspace::default()))
    }

    fn prepare_skill(&self, _request: &FirstMessageSkillRequest<'_>) -> Result<PreparedSkillInvocation, String> {
        Err("Skill unavailable".to_owned())
    }

    fn report_analytics(&self, event: &str, props: Object) {
        self.sent.lock().unwrap().push((event.to_owned(), props));
    }
}

/// ts: first-message committer reports browser_grab_sent once on commit and not on replay
#[test]
fn first_message_committer_reports_browser_grab_sent_once_on_commit_and_not_on_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = ChatStore::new(dir.path().to_path_buf(), ChatStoreOptions::default());
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let workspaces = Arc::new(WorkspaceOperationRegistry::new());
    let sent = Arc::new(Mutex::new(Vec::<(String, Object)>::new()));
    let deps = Arc::new(GrabCommitDeps { store, admission, workspaces, sent: sent.clone() });
    let committer = FirstMessageCommitter::new(deps.clone());
    let owner = Arc::new(RendererDocumentOwner::new("doc-grab-1"));

    let element = GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: "el_analytics".to_owned(),
        label: "<PricingCard />".to_owned(),
        framework: GrabbedElementFramework::React,
        component_name: Some("PricingCard".to_owned()),
        component_stack: None,
        source: None,
        props: None,
        tag_name: "section".to_owned(),
        selector: "main > section.pricing".to_owned(),
        role: None,
        accessible_name: None,
        html_snippet: r#"<section class="pricing"></section>"#.to_owned(),
        text_preview: None,
        attributes: None,
        computed_styles: None,
        bounding_box: GrabbedElementBoundingBox { x: 0.0, y: 0.0, width: 400.0, height: 220.0 },
        page_url: "http://localhost:3000/pricing".to_owned(),
        page_title: None,
        viewport: None,
        in_iframe: None,
        thumbnail_attachment_id: Some(grabbed_element_thumbnail_id("el_analytics").unwrap()),
        captured_at: 1_700_000_000_000.0,
    };

    let parsed = parse_chat_first_message(Some(&json!({
        "draftId": "33333333-3333-4333-8333-333333333333",
        "workspaceId": "workspace-1",
        "providerId": "openai",
        "model": "test-model",
        "turnId": "turn-grab-analytics",
        "message": {
            "role": "user",
            "content": "",
            "attachments": [{
                "id": grabbed_element_thumbnail_id("el_analytics").unwrap(),
                "name": "PricingCard.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": GRAB_TINY_PNG_BYTES,
                "data": GRAB_TINY_PNG,
            }],
            "grabbedElements": [element.to_aiden_value()],
        },
    })))
    .unwrap();

    let committed = committer.commit(&parsed, &owner).unwrap();
    let msgs = committed.chat.get("messages").and_then(Value::as_array).unwrap();
    assert_eq!(msgs[0].get("grabbedElements"), Some(&json!([element.to_aiden_value()])));

    let events = sent.lock().unwrap().clone();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "chat_created");
    assert_eq!(events[0].1.get("workspace_kind").and_then(Value::as_str), Some("folder"));
    assert_eq!(events[1].0, "browser_grab_sent");
    assert_eq!(events[1].1.get("count_bucket").and_then(Value::as_str), Some("1"));
    assert_eq!(events[1].1.get("with_screenshot").and_then(Value::as_bool), Some(true));

    // Replay confirms delivery without double-counting analytics.
    let chat_id = committed.chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    deps.admission().release_matching(&chat_id, &parsed.append.turn_id, owner.document_id());
    let _ = committer.commit(&parsed, &owner).unwrap();
    assert_eq!(sent.lock().unwrap().len(), 2);
}
