//! port-of: renderer/lib/hosts/remote-new-chat.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
use aiden_peer::hosts::host_chat_adapter::{
    ChatRunInputAdmissionResult, HostAvailability, HostChatAdapter, HostChatApprovalInput, HostChatApprovalResult,
    HostChatAttachmentUpload, HostChatCancelInput, HostChatCapability, HostChatControlError, HostChatInput,
    HostChatObserver, HostChatQuestionInput, HostChatQuestionResult, HostChatRenameInput, HostChatResult,
    HostChatSendInput, HostChatStatus, HostChatTurnReceipt, HostChatWindowRequest, HostStagedAttachment, Unsubscribe,
};
use aiden_peer::hosts::host_resources::{
    HostBrowserEntry, HostBrowserLocation, HostBrowserRoot, HostCreatedChat, HostCreatedWorkspace, HostFolderSelection,
    HostModelChoice, HostNewChatInput, HostWorkspaceCreate,
};
use aiden_peer::hosts::remote_chat_mapper::RemoteMessagesWindow;
use aiden_peer::hosts::remote_new_chat::{
    HostFolderChoice, RemoteNewChatControl, RemoteNewChatHost, RemoteNewChatMemory, host_folder_choice,
    host_folder_place_ancestor, host_folder_place_entry, host_folder_place_root,
};
use async_trait::async_trait;
use indexmap::IndexMap;
use tokio::sync::Notify;

fn lost() -> HostChatControlError {
    HostChatControlError::new("outcome_unknown", "lost")
}

struct FakeHostState {
    status: HostChatStatus,
    granted: BTreeSet<HostChatCapability>,
    chats: IndexMap<String, (HostCreatedChat, Option<HostModelChoice>)>,
    workspaces: IndexMap<String, HostCreatedWorkspace>,
    turns: IndexMap<String, (String, String, Option<Vec<String>>)>,
    staged: BTreeSet<String>,
    ledger: BTreeMap<String, String>,
    calls: Vec<String>,
    lose: BTreeSet<String>,
    refuse: BTreeSet<String>,
    vanish: bool,
    upload_limit: usize,
    selections: BTreeMap<String, String>,
    handles: BTreeMap<String, String>,
    listings: usize,
    uploads: usize,
    hold: Option<Arc<Notify>>,
}

impl Default for FakeHostState {
    fn default() -> Self {
        Self {
            status: HostChatStatus { availability: HostAvailability::Online, generation: 1, blocked_reason: None },
            granted: BTreeSet::new(),
            chats: IndexMap::new(),
            workspaces: IndexMap::new(),
            turns: IndexMap::new(),
            staged: BTreeSet::new(),
            ledger: BTreeMap::new(),
            calls: Vec::new(),
            lose: BTreeSet::new(),
            refuse: BTreeSet::new(),
            vanish: false,
            upload_limit: usize::MAX,
            selections: BTreeMap::new(),
            handles: BTreeMap::new(),
            listings: 0,
            uploads: 0,
            hold: None,
        }
    }
}

struct FakeHost {
    st: Mutex<FakeHostState>,
}

impl FakeHost {
    fn new() -> Arc<Self> {
        let mut granted = BTreeSet::new();
        for c in [
            HostChatCapability::Send,
            HostChatCapability::Attach,
            HostChatCapability::CreateChat,
            HostChatCapability::CreateWorkspace,
            HostChatCapability::BrowseFolders,
            HostChatCapability::BotChats,
        ] {
            granted.insert(c);
        }
        Arc::new(Self {
            st: Mutex::new(FakeHostState {
                status: HostChatStatus { availability: HostAvailability::Online, generation: 1, blocked_reason: None },
                granted,
                upload_limit: usize::MAX,
                ..Default::default()
            }),
        })
    }

    fn list_folder(&self, folder: &str, shown: Option<&str>) -> HostFolderChoice {
        let mut st = self.st.lock().unwrap();
        st.listings += 1;
        let location = format!("loc-{}", st.listings);
        st.handles.clear();
        st.handles.insert(location.clone(), folder.to_owned());
        let home = host_folder_place_root(&HostBrowserRoot {
            id: "root-home".to_owned(),
            label: "Home".to_owned(),
            location: "loc-home".to_owned(),
        });
        let place = host_folder_place_entry(
            &home,
            &HostBrowserEntry { id: format!("entry-{folder}"), name: shown.unwrap_or(folder).to_owned(), location },
        );
        host_folder_choice(&place)
    }
}

#[async_trait]
impl HostChatAdapter for FakeHost {
    fn host_id(&self) -> &str {
        "host-b"
    }
    fn status(&self) -> HostChatStatus {
        self.st.lock().unwrap().status.clone()
    }
    fn on_status(&self, _listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe {
        Box::new(|| {})
    }
    fn on_chat_changed(&self, _listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe {
        Box::new(|| {})
    }
    async fn ready(&self) {}
    fn capabilities(&self) -> BTreeSet<HostChatCapability> {
        self.st.lock().unwrap().granted.clone()
    }
    async fn get_messages_window(
        &self,
        _chat_id: &str,
        _req: HostChatWindowRequest,
    ) -> HostChatResult<RemoteMessagesWindow> {
        unreachable!()
    }
    fn observe(&self, _chat_id: &str, _observer: Arc<dyn HostChatObserver>) -> Unsubscribe {
        Box::new(|| {})
    }
    async fn mark_read(&self, _chat_id: &str, _through: Option<&str>) -> HostChatResult<()> {
        Ok(())
    }
    async fn send(&self, chat_id: &str, input: HostChatSendInput) -> Result<HostChatTurnReceipt, HostChatControlError> {
        let hold = {
            let mut st = self.st.lock().unwrap();
            st.calls.push(format!("send:{chat_id}"));
            st.hold.clone()
        };
        if let Some(notify) = hold {
            notify.notified().await;
        }
        let mut st = self.st.lock().unwrap();
        if st.vanish {
            st.vanish = false;
            return Err(lost());
        }
        if st.refuse.remove("send") {
            return Err(HostChatControlError::new("busy", "Busy."));
        }
        if !st.turns.contains_key(&input.idempotency_key) {
            if let Some(ids) = &input.attachment_ids {
                for id in ids {
                    st.staged.remove(id);
                }
            }
            st.turns.insert(input.idempotency_key.clone(), (chat_id.to_owned(), input.text, input.attachment_ids));
        }
        if st.lose.remove("send") {
            return Err(lost());
        }
        let idx = st.turns.get_index_of(&input.idempotency_key).unwrap() + 1;
        let turn_id = format!("turn-{idx}");
        Ok(HostChatTurnReceipt { stream_id: format!("run-{turn_id}"), turn_id })
    }
    fn supports_upload_attachment(&self) -> bool {
        true
    }
    async fn upload_attachment(
        &self,
        chat_id: &str,
        upload: HostChatAttachmentUpload,
    ) -> Option<Result<HostStagedAttachment, HostChatControlError>> {
        let mut st = self.st.lock().unwrap();
        if st.staged.len() >= st.upload_limit {
            return Some(Err(HostChatControlError::new("rate_limited", "Too many unused attachments.")));
        }
        st.uploads += 1;
        let id = format!("att-{}", st.uploads);
        let name = match &upload {
            HostChatAttachmentUpload::Text { name, .. } | HostChatAttachmentUpload::Image { name, .. } => name.clone(),
        };
        st.calls.push(format!("upload:{chat_id}:{name}"));
        st.staged.insert(id.clone());
        Some(Ok(HostStagedAttachment { id, name, size: 1 }))
    }
    async fn remove_attachment(&self, chat_id: &str, attachment_id: &str) -> Result<(), HostChatControlError> {
        let mut st = self.st.lock().unwrap();
        st.calls.push(format!("release:{chat_id}:{attachment_id}"));
        st.staged.remove(attachment_id);
        Ok(())
    }
    async fn cancel(&self, _chat_id: &str, _input: HostChatCancelInput) -> Result<bool, HostChatControlError> {
        Ok(false)
    }
    async fn respond_approval(
        &self,
        _chat_id: &str,
        _input: HostChatApprovalInput,
    ) -> Result<HostChatApprovalResult, HostChatControlError> {
        Ok(HostChatApprovalResult::Applied)
    }
    async fn answer_question(
        &self,
        _chat_id: &str,
        _input: HostChatQuestionInput,
    ) -> Result<HostChatQuestionResult, HostChatControlError> {
        Ok(HostChatQuestionResult { status: None })
    }
    async fn submit_input(
        &self,
        _chat_id: &str,
        _input: HostChatInput,
    ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
        unreachable!()
    }
    async fn rename(&self, _chat_id: &str, _input: HostChatRenameInput) -> Result<(), HostChatControlError> {
        Ok(())
    }
    async fn remove(&self, _chat_id: &str, _revision: Option<&str>) -> Result<(), HostChatControlError> {
        Ok(())
    }
}

#[async_trait]
impl RemoteNewChatHost for FakeHost {
    async fn create_chat(&self, input: HostNewChatInput, key: String) -> Result<HostCreatedChat, HostChatControlError> {
        let mut st = self.st.lock().unwrap();
        st.calls.push(format!("createChat:{}", input.workspace_id));
        if st.refuse.remove("create") {
            st.ledger.insert(key.clone(), "refused".to_owned());
        }
        if st.ledger.get(&key).map(String::as_str) == Some("refused") {
            return Err(HostChatControlError::new("not_found", "No such project."));
        }
        let id = if let Some(existing) = st.ledger.get(&key) {
            existing.clone()
        } else {
            let id = format!("chat-{}", st.chats.len() + 1);
            st.ledger.insert(key, id.clone());
            st.chats.insert(
                id.clone(),
                (HostCreatedChat { id: id.clone(), workspace_id: input.workspace_id, bot_id: None }, input.model),
            );
            id
        };
        if st.lose.remove("create") {
            return Err(lost());
        }
        Ok(st.chats[&id].0.clone())
    }

    async fn create_workspace(
        &self,
        body: HostWorkspaceCreate,
        key: String,
    ) -> Result<HostCreatedWorkspace, HostChatControlError> {
        let mut st = self.st.lock().unwrap();
        let mode = match &body {
            HostWorkspaceCreate::Scratch => "scratch",
            HostWorkspaceCreate::Folderless { .. } => "folderless",
            HostWorkspaceCreate::SelectedFolder { .. } => "selected-folder",
        };
        st.calls.push(format!("createWorkspace:{mode}"));
        let id = if let Some(existing) = st.ledger.get(&key) {
            existing.clone()
        } else {
            let name = match body {
                HostWorkspaceCreate::Scratch => "Scratch".to_owned(),
                HostWorkspaceCreate::Folderless { name } => name,
                HostWorkspaceCreate::SelectedFolder { selection, .. } => {
                    let Some(location) = st.selections.remove(&selection) else {
                        return Err(HostChatControlError::new("invalid_request", "That folder selection expired."));
                    };
                    if st.workspaces.values().any(|w| w.name == location) {
                        return Err(HostChatControlError::new("already_exists", "That folder is already a project."));
                    }
                    location
                }
            };
            let id = format!("ws-{}", st.workspaces.len() + 1);
            st.ledger.insert(key, id.clone());
            st.workspaces.insert(id.clone(), HostCreatedWorkspace { id: id.clone(), name });
            id
        };
        if st.lose.remove("workspace") {
            return Err(lost());
        }
        Ok(st.workspaces[&id].clone())
    }

    async fn create_bot_chat(&self, bot_id: &str, key: String) -> Result<HostCreatedChat, HostChatControlError> {
        let mut st = self.st.lock().unwrap();
        st.calls.push(format!("createBotChat:{bot_id}"));
        let chat = if let Some((existing, _)) = st.chats.values().find(|(c, _)| c.bot_id.as_deref() == Some(bot_id)) {
            existing.clone()
        } else {
            let id = format!("chat-{}", st.chats.len() + 1);
            let chat =
                HostCreatedChat { id: id.clone(), workspace_id: "ws-bots".to_owned(), bot_id: Some(bot_id.to_owned()) };
            st.chats.insert(id, (chat.clone(), None));
            chat
        };
        st.ledger.insert(key, chat.id.clone());
        if st.lose.remove("bot") {
            return Err(lost());
        }
        Ok(chat)
    }

    async fn select_folder(&self, location: &str) -> Result<HostFolderSelection, HostChatControlError> {
        let mut st = self.st.lock().unwrap();
        st.calls.push(format!("select:{location}"));
        let Some(folder) = st.handles.get(location).cloned() else {
            return Err(HostChatControlError::new("not_found", "That folder handle is stale."));
        };
        let selection = format!("sel-{}", st.selections.len() + st.calls.len());
        st.selections.insert(selection.clone(), folder.clone());
        Ok(HostFolderSelection { selection, display_name: folder })
    }
}

fn setup() -> (Arc<FakeHost>, Arc<RemoteNewChatControl>, Arc<ChatIntentLedger>, Arc<RemoteNewChatMemory>) {
    let host = FakeHost::new();
    let ledger = Arc::new(ChatIntentLedger::default());
    let memory = Arc::new(RemoteNewChatMemory::new());
    let ctrl = RemoteNewChatControl::new(host.clone(), ledger.clone(), memory.clone());
    let _ignored = ctrl.attach();
    (host, ctrl, ledger, memory)
}

fn target() -> HostNewChatInput {
    HostNewChatInput {
        workspace_id: "ws-b".to_owned(),
        model: Some(HostModelChoice { provider_id: "acme".to_owned(), model_id: "fast".to_owned() }),
    }
}

fn notes() -> HostChatAttachmentUpload {
    HostChatAttachmentUpload::Text {
        name: "notes.md".to_owned(),
        mime_type: "text/markdown".to_owned(),
        text: "# Notes".to_owned(),
    }
}

/// ts: a new chat is created in the host's project with the chosen model, then its first turn starts there
#[tokio::test]
async fn a_new_chat_is_created_in_the_hosts_project_with_the_chosen_model_then_its_first_turn_starts_there() {
    let (host, c, _, _) = setup();
    let started = c.start(target(), "Plan the release", &[notes()]).await.unwrap();
    assert_eq!(started.chat_id, "chat-1");
    let st = host.st.lock().unwrap();
    assert_eq!(st.chats["chat-1"].0.workspace_id, "ws-b");
    assert_eq!(st.chats["chat-1"].1, target().model);
    assert_eq!(
        st.turns.values().collect::<Vec<_>>(),
        vec![&("chat-1".to_owned(), "Plan the release".to_owned(), Some(vec!["att-1".to_owned()]))]
    );
    assert_eq!(st.calls, vec!["createChat:ws-b", "upload:chat-1:notes.md", "send:chat-1"]);
    assert!(!c.get_snapshot().starting);
}

/// ts: a lost create answer is resent with the same key, so the host makes one chat
#[tokio::test]
async fn a_lost_create_answer_is_resent_with_the_same_key_so_the_host_makes_one_chat() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("create".into());
    let err = c.start(target(), "Hello", &[]).await.unwrap_err();
    assert_eq!(err.code, "create_unconfirmed");
    assert_eq!(err.retryable, Some(true));
    assert_eq!(host.st.lock().unwrap().turns.len(), 0);

    let started = c.start(target(), "Hello", &[]).await.unwrap();
    assert_eq!(host.st.lock().unwrap().chats.len(), 1);
    assert_eq!(started.chat_id, "chat-1");
    assert_eq!(host.st.lock().unwrap().turns.len(), 1);
}

/// ts: changing the project or model after a lost create asks the host for a different chat
#[tokio::test]
async fn changing_the_project_or_model_after_a_lost_create_asks_the_host_for_a_different_chat() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("create".into());
    assert_eq!(c.start(target(), "Hello", &[]).await.unwrap_err().code, "create_unconfirmed");
    c.start(HostNewChatInput { workspace_id: "ws-c".into(), model: None }, "Hello", &[]).await.unwrap();
    let ws: Vec<String> = host.st.lock().unwrap().chats.values().map(|(ch, _)| ch.workspace_id.clone()).collect();
    assert_eq!(ws, vec!["ws-b", "ws-c"]);
}

/// ts: a definite create refusal starts over with a new key on the next attempt
#[tokio::test]
async fn a_definite_create_refusal_starts_over_with_a_new_key_on_the_next_attempt() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().refuse.insert("create".into());
    assert_eq!(c.start(target(), "Hello", &[]).await.unwrap_err().code, "not_found");
    let started = c.start(target(), "Hello", &[]).await.unwrap();
    assert_eq!(started.chat_id, "chat-1");
}

/// ts: a lost first turn is held as unresolved and retried with the same key
#[tokio::test]
async fn a_lost_first_turn_is_held_as_unresolved_and_retried_with_the_same_key() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("send".into());
    assert_eq!(c.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "outcome_unknown");

    let unresolved = c.get_snapshot().unresolved.unwrap();
    assert_eq!(unresolved.chat_id, "chat-1");
    assert_eq!(unresolved.text, "Hello");
    assert_eq!(c.start(target(), "Another", &[]).await.unwrap_err().code, "unresolved");

    assert_eq!(c.retry_unresolved().await.unwrap(), "chat-1");
    assert_eq!(host.st.lock().unwrap().turns.len(), 1);
    assert_eq!(host.st.lock().unwrap().chats.len(), 1);
    assert!(c.get_snapshot().unresolved.is_none());
    assert_eq!(host.st.lock().unwrap().calls.iter().filter(|x| x.starts_with("upload")).count(), 1);
}

/// ts: a refused first turn keeps the empty chat for the next attempt and releases its uploads
#[tokio::test]
async fn a_refused_first_turn_keeps_the_empty_chat_for_the_next_attempt_and_releases_its_uploads() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().refuse.insert("send".into());
    assert_eq!(c.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "busy");
    assert_eq!(host.st.lock().unwrap().staged.len(), 0);

    c.start(target(), "Hello again", &[]).await.unwrap();
    assert_eq!(host.st.lock().unwrap().chats.len(), 1);
    let creates: Vec<_> =
        host.st.lock().unwrap().calls.iter().filter(|x| x.starts_with("createChat")).cloned().collect();
    assert_eq!(creates, vec!["createChat:ws-b"]);
    let texts: Vec<_> = host.st.lock().unwrap().turns.values().map(|(_, t, _)| t.clone()).collect();
    assert_eq!(texts, vec!["Hello again"]);
}

/// ts: dismissing an unresolved first turn sends nothing
#[tokio::test]
async fn dismissing_an_unresolved_first_turn_sends_nothing() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("send".into());
    assert_eq!(c.start(target(), "Hello", &[]).await.unwrap_err().code, "outcome_unknown");
    let before = host.st.lock().unwrap().calls.len();
    assert_eq!(c.dismiss_unresolved().await.map(|u| u.chat_id).as_deref(), Some("chat-1"));
    assert!(c.get_snapshot().unresolved.is_none());
    assert_eq!(host.st.lock().unwrap().calls.len(), before);
}

/// ts: an offline host or a missing grant refuses before anything reaches the host
#[tokio::test]
async fn an_offline_host_or_a_missing_grant_refuses_before_anything_reaches_the_host() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().status.availability = HostAvailability::Offline;
    assert_eq!(c.start(target(), "Hello", &[]).await.unwrap_err().code, "host_unavailable");

    {
        let mut st = host.st.lock().unwrap();
        st.status.availability = HostAvailability::Online;
        st.granted = BTreeSet::from([HostChatCapability::Send, HostChatCapability::CreateChat]);
    }
    assert_eq!(c.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "unsupported");
    assert_eq!(c.create_workspace(HostWorkspaceCreate::Scratch).await.unwrap_err().code, "unsupported");
    assert_eq!(c.open_bot_chat("bot-1").await.unwrap_err().code, "unsupported");
    assert!(host.st.lock().unwrap().calls.is_empty());
}

/// ts: a project whose create answer was lost is created once when asked again
#[tokio::test]
async fn a_project_whose_create_answer_was_lost_is_created_once_when_asked_again() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("workspace".into());
    let req = HostWorkspaceCreate::Folderless { name: "Launch".into() };
    assert_eq!(c.create_workspace(req.clone()).await.unwrap_err().code, "outcome_unknown");
    let ws = c.create_workspace(req.clone()).await.unwrap();
    assert_eq!(host.st.lock().unwrap().workspaces.len(), 1);
    assert_eq!(ws.name, "Launch");

    c.create_workspace(req).await.unwrap();
    assert_eq!(host.st.lock().unwrap().workspaces.len(), 2);
}

/// ts: opening a Bot's chat returns the host's canonical chat for that Bot
#[tokio::test]
async fn opening_a_bots_chat_returns_the_hosts_canonical_chat_for_that_bot() {
    let (host, c, _, _) = setup();
    let first = c.open_bot_chat("bot-1").await.unwrap();
    let again = c.open_bot_chat("bot-1").await.unwrap();
    assert_eq!(first, again);
    assert_eq!(
        host.st.lock().unwrap().chats.values().filter(|(ch, _)| ch.bot_id.as_deref() == Some("bot-1")).count(),
        1
    );
}

/// ts: a lost first turn and a lost create both survive the control being rebuilt
#[tokio::test]
async fn a_lost_first_turn_and_a_lost_create_both_survive_the_control_being_rebuilt() {
    let (host, first, ledger, memory) = setup();
    host.st.lock().unwrap().lose.insert("create".into());
    assert_eq!(first.start(target(), "Hello", &[]).await.unwrap_err().code, "create_unconfirmed");

    let second = RemoteNewChatControl::new(host.clone(), ledger.clone(), memory.clone());
    let _ignored = second.attach();
    host.st.lock().unwrap().lose.insert("send".into());
    assert_eq!(second.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "outcome_unknown");
    assert_eq!(host.st.lock().unwrap().chats.len(), 1);

    let third = RemoteNewChatControl::new(host.clone(), ledger, memory);
    let _ignored = third.attach();
    assert_eq!(third.get_snapshot().unresolved.as_ref().map(|u| u.text.as_str()), Some("Hello"));
    assert_eq!(third.retry_unresolved().await.unwrap(), "chat-1");
    assert_eq!(host.st.lock().unwrap().turns.len(), 1);
    assert!(second.get_snapshot().unresolved.is_none());
}

/// ts: choosing the same folder again after a lost answer makes one project, even from a fresh listing
#[tokio::test]
async fn choosing_the_same_folder_again_after_a_lost_answer_makes_one_project_even_from_a_fresh_listing() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("workspace".into());
    assert_eq!(c.create_folder_workspace(&host.list_folder("launch", None)).await.unwrap_err().code, "outcome_unknown");

    let created = c.create_folder_workspace(&host.list_folder("launch", None)).await.unwrap();
    assert_eq!(created.name, "launch");
    assert_eq!(host.st.lock().unwrap().workspaces.len(), 1);
    assert_eq!(host.st.lock().unwrap().calls.iter().filter(|x| x.starts_with("select:")).count(), 1);

    assert_eq!(c.create_folder_workspace(&host.list_folder("launch", None)).await.unwrap_err().code, "already_exists");
    assert_eq!(c.create_folder_workspace(&host.list_folder("launch", None)).await.unwrap_err().code, "already_exists");
    assert_eq!(host.st.lock().unwrap().calls.iter().filter(|x| x.starts_with("select:")).count(), 3);
}

/// ts: a different folder after a lost answer is its own project
#[tokio::test]
async fn a_different_folder_after_a_lost_answer_is_its_own_project() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("workspace".into());
    assert_eq!(c.create_folder_workspace(&host.list_folder("launch", None)).await.unwrap_err().code, "outcome_unknown");
    let other = c.create_folder_workspace(&host.list_folder("notes", None)).await.unwrap();
    assert_eq!(other.name, "notes");
    let mut names: Vec<_> = host.st.lock().unwrap().workspaces.values().map(|w| w.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["launch", "notes"]);
}

/// ts: two folders the host shows under the same name are separate projects after a lost answer
#[tokio::test]
async fn two_folders_the_host_shows_under_the_same_name_are_separate_projects_after_a_lost_answer() {
    let (host, c, _, _) = setup();
    host.st.lock().unwrap().lose.insert("workspace".into());
    assert_eq!(
        c.create_folder_workspace(&host.list_folder("draft\u{0007}", Some("draft\u{FFFD}"))).await.unwrap_err().code,
        "outcome_unknown"
    );
    let other = c.create_folder_workspace(&host.list_folder("draft\u{0008}", Some("draft\u{FFFD}"))).await.unwrap();
    assert_eq!(other.name, "draft\u{0008}");
    assert_eq!(host.st.lock().unwrap().workspaces.len(), 2);
}

/// ts: a browsed folder is named by the host's IDs, whichever way the browser reached it
#[test]
fn a_browsed_folder_is_named_by_the_hosts_ids_whichever_way_the_browser_reached_it() {
    let root = host_folder_place_root(&HostBrowserRoot {
        id: "root-1".into(),
        label: "Projects".into(),
        location: "loc-1".into(),
    });
    let site = host_folder_place_entry(
        &root,
        &HostBrowserEntry { id: "entry-site".into(), name: "site".into(), location: "loc-2".into() },
    );
    let src = host_folder_place_entry(
        &site,
        &HostBrowserEntry { id: "entry-src".into(), name: "src".into(), location: "loc-3".into() },
    );

    let relisted = host_folder_place_entry(
        &root,
        &HostBrowserEntry { id: "entry-site".into(), name: "site".into(), location: "loc-9".into() },
    );
    assert_eq!(host_folder_choice(&relisted).identity, host_folder_choice(&site).identity);
    assert_eq!(host_folder_choice(&relisted).location, "loc-9");

    let via_crumb =
        host_folder_place_ancestor(&src, &HostBrowserLocation { label: "site".into(), location: "loc-4".into() }, 1);
    assert_eq!(host_folder_choice(&via_crumb).identity, host_folder_choice(&site).identity);
    let root_via_crumb = host_folder_place_ancestor(
        &src,
        &HostBrowserLocation { label: "Projects".into(), location: "loc-5".into() },
        0,
    );
    assert_eq!(host_folder_choice(&root_via_crumb).identity, host_folder_choice(&root).identity);

    let lookalike = host_folder_place_entry(
        &root,
        &HostBrowserEntry { id: "entry-other".into(), name: "site".into(), location: "loc-6".into() },
    );
    assert_ne!(host_folder_choice(&lookalike).identity, host_folder_choice(&site).identity);
    assert_ne!(host_folder_choice(&site).identity, host_folder_choice(&root).identity);
}

/// ts: a control rebuilt while a first message is in flight cannot send another
#[tokio::test]
async fn a_control_rebuilt_while_a_first_message_is_in_flight_cannot_send_another() {
    let (host, first, ledger, memory) = setup();
    let release = Arc::new(Notify::new());
    host.st.lock().unwrap().hold = Some(release.clone());
    let task = tokio::spawn({
        let first = first.clone();
        async move { first.start(target(), "Hello", &[]).await }
    });
    while !host.st.lock().unwrap().calls.iter().any(|c| c.starts_with("send:")) {
        tokio::task::yield_now().await;
    }

    let second = RemoteNewChatControl::new(host.clone(), ledger, memory);
    let _ignored = second.attach();
    assert!(second.get_snapshot().starting);
    assert_eq!(second.start(target(), "Hello", &[]).await.unwrap_err().code, "busy");

    host.st.lock().unwrap().hold = None;
    release.notify_waiters();
    assert_eq!(task.await.unwrap().unwrap().chat_id, "chat-1");
    assert_eq!(host.st.lock().unwrap().calls.iter().filter(|c| c.starts_with("send:")).count(), 1);
    assert!(!second.get_snapshot().starting);
}

/// ts: dismissing a first turn that never arrived frees its uploads for the next chat
#[tokio::test]
async fn dismissing_a_first_turn_that_never_arrived_frees_its_uploads_for_the_next_chat() {
    let (host, c, _, _) = setup();
    {
        let mut st = host.st.lock().unwrap();
        st.upload_limit = 1;
        st.vanish = true;
    }
    assert_eq!(c.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "outcome_unknown");
    assert_eq!(host.st.lock().unwrap().staged.len(), 1);

    c.dismiss_unresolved().await;
    c.start(HostNewChatInput { workspace_id: "ws-c".into(), model: None }, "Hello again", &[notes()]).await.unwrap();
    let texts: Vec<_> = host.st.lock().unwrap().turns.values().map(|(_, t, _)| t.clone()).collect();
    assert_eq!(texts, vec!["Hello again"]);
}

/// ts: a first turn the host refuses on retry frees its uploads, and the next send reuses the empty chat
#[tokio::test]
async fn a_first_turn_the_host_refuses_on_retry_frees_its_uploads_and_the_next_send_reuses_the_empty_chat() {
    let (host, c, _, _) = setup();
    {
        let mut st = host.st.lock().unwrap();
        st.upload_limit = 1;
        st.vanish = true;
    }
    assert_eq!(c.start(target(), "Hello", &[notes()]).await.unwrap_err().code, "outcome_unknown");

    host.st.lock().unwrap().refuse.insert("send".into());
    assert_eq!(c.retry_unresolved().await.unwrap_err().code, "busy");
    assert!(c.get_snapshot().unresolved.is_none());
    let started = c.start(target(), "Hello again", &[notes()]).await.unwrap();
    assert_eq!(started.chat_id, "chat-1");
    let texts: Vec<_> = host.st.lock().unwrap().turns.values().map(|(_, t, _)| t.clone()).collect();
    assert_eq!(texts, vec!["Hello again"]);
}
