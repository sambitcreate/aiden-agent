//! Which workspace a chat is made in or moved to (`create` and `moveEmptyToWorkspace` in
//! `main/services/chat-application-service.ts`, wired by `packages/cli/src/remote-chats.ts`). Both
//! hold the server's one workspace gate, so a chat never lands in a workspace that is being
//! removed or changed meanwhile.

use std::sync::{Mutex, PoisonError};

use aiden_chats::application::WorkspaceOperationAdmission;
use aiden_chats::deletion::ChatDeletionGate;
use aiden_chats::store::{ChatStore, ChatStoreError, NewChat};
use aiden_json::{Object, Value};
use aiden_remote_host::error::ServiceError;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{ChatCreateOptions, assert_chat_revision};
use aiden_skills::workspace_gate::WorkspaceAdmission;

use super::workspaces::CliWorkspaceRuntime;

const WORKSPACE_GONE: &str = "The selected workspace is no longer available.";
const CHANGED_BEFORE_CREATE: &str = "The workspace changed before the chat was created.";
const CHANGED_BEFORE_MOVE: &str = "The workspace changed before the chat could move.";
const CHAT_IS_BUSY: &str = "Finish or stop the current response before changing workspaces.";
const REFUSED: &str = "refused";

/// Workspaces held while one chat enters or leaves them.
struct Held {
    admissions: Vec<WorkspaceAdmission>,
    /// A change of the workspace waits until these are over.
    operations: Vec<WorkspaceOperationAdmission>,
}

impl Held {
    fn changed(&self) -> bool {
        self.admissions.iter().any(WorkspaceAdmission::aborted)
            || self.operations.iter().any(WorkspaceOperationAdmission::aborted)
    }
}

fn changing(message: &str) -> HostError {
    ServiceError::new(ErrorCode::RateLimited, message, 429).retryable().into()
}

/// Holds `ids` in one order, so two moves the other way round cannot wait for each other.
fn hold(workspaces: &CliWorkspaceRuntime, ids: &[&str]) -> HostResult<Held> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let mut held = Held { admissions: Vec::new(), operations: Vec::new() };
    for id in ids {
        held.admissions.push(workspaces.host.mutations.admit(id).map_err(|refusal| changing(refusal.0))?);
        held.operations.push(workspaces.host.operations.admit(id));
    }
    Ok(held)
}

fn require_workspace(workspaces: &CliWorkspaceRuntime, id: &str) -> HostResult<()> {
    match workspaces.get_record(id).map_err(HostError::msg)? {
        Some(_) => Ok(()),
        None => Err(HostError::service(ErrorCode::WorkspaceUnavailable, WORKSPACE_GONE, 409)),
    }
}

/// `create(input, owner, options)`: a new empty chat in a workspace that is there and stays there
/// until the chat is saved.
pub(super) fn create(
    store: &ChatStore,
    workspaces: &CliWorkspaceRuntime,
    workspace_id: &str,
    selection: (Option<&str>, Option<&str>),
    options: &ChatCreateOptions,
) -> HostResult<Object> {
    let held = hold(workspaces, &[workspace_id])?;
    require_workspace(workspaces, workspace_id)?;
    let unchanged =
        || if held.changed() { Err(ChatStoreError::Refused(CHANGED_BEFORE_CREATE.to_owned())) } else { Ok(()) };
    let created = store.create(NewChat {
        workspace_id: Some(workspace_id.to_owned()),
        provider_id: selection.0.map(str::to_owned),
        model: selection.1.map(str::to_owned),
        started_by: options.started_by.clone(),
        assert_current: Some(&unchanged),
        ..Default::default()
    });
    created.map_err(|error| match error {
        ChatStoreError::Refused(message) if message == CHANGED_BEFORE_CREATE => changing(&message),
        error => HostError::msg(error.to_string()),
    })
}

/// The chats a move works on, and whether one of them is answering.
pub(super) struct MovableChats<'a> {
    pub(super) store: &'a ChatStore,
    pub(super) deletion: &'a ChatDeletionGate,
    pub(super) is_busy: &'a dyn Fn(&str) -> bool,
}

/// `moveEmptyToWorkspace(chatId, workspaceId, { assertCurrent })`: refused while the chat answers
/// or is being deleted, and into a workspace that is gone or changing.
pub(super) fn move_empty(
    chats: &MovableChats<'_>,
    workspaces: &CliWorkspaceRuntime,
    chat_id: &str,
    workspace_id: &str,
    revision: &str,
) -> HostResult<Object> {
    let busy = || HostError::service(ErrorCode::OperationInProgress, CHAT_IS_BUSY, 409);
    if (chats.is_busy)(chat_id) {
        return Err(busy());
    }
    // `beginChatWorkspaceChange`: no turn, deletion or second move starts in this chat meanwhile.
    let moving = chats.deletion.begin(chat_id).map_err(|_| busy())?;
    let moved = if (chats.is_busy)(chat_id) {
        Err(busy())
    } else {
        move_held(chats.store, workspaces, chat_id, workspace_id, revision)
    };
    moving.release();
    moved
}

fn move_held(
    store: &ChatStore,
    workspaces: &CliWorkspaceRuntime,
    chat_id: &str,
    workspace_id: &str,
    revision: &str,
) -> HostResult<Object> {
    let left = store
        .get(chat_id)
        .map_err(|error| HostError::msg(error.to_string()))?
        .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404))?;
    let left = left.get("workspaceId").and_then(Value::as_str).unwrap_or("default").to_owned();
    let held = hold(workspaces, &[left.as_str(), workspace_id])?;
    require_workspace(workspaces, workspace_id)?;

    let refusal: Mutex<Option<HostError>> = Mutex::new(None);
    let check = |chat: &Object| {
        let checked = if chat.contains_key("botId") {
            Err(HostError::msg("Bot conversations stay in their Aiden-managed folder."))
        } else if held.changed() {
            Err(changing(CHANGED_BEFORE_MOVE))
        } else {
            assert_chat_revision(revision, chat)
        };
        checked.map_err(|error| {
            *refusal.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            ChatStoreError::Refused(REFUSED.to_owned())
        })
    };
    store.move_empty_chat_to_workspace_if(chat_id, workspace_id, &check).map_err(|error| {
        let refused = refusal.lock().unwrap_or_else(PoisonError::into_inner).take();
        refused.unwrap_or_else(|| HostError::msg(error.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use aiden_chats::store::ChatStoreOptions;
    use aiden_remote_host::chats::chat_revision;

    use super::*;

    struct Rig {
        _folder: tempfile::TempDir,
        store: ChatStore,
        deletion: ChatDeletionGate,
        workspaces: CliWorkspaceRuntime,
    }

    impl Rig {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let record = |id: &str| {
                let place = folder.path().join(id);
                std::fs::create_dir(&place).unwrap();
                serde_json::json!({ "id": id, "name": id, "folderPath": place, "access": "ask", "createdAt": 1, "updatedAt": 1 })
            };
            let records = serde_json::json!([record("here"), record("there")]);
            std::fs::write(folder.path().join("workspaces.json"), records.to_string()).unwrap();
            let chats = folder.path().join("chats");
            std::fs::create_dir(&chats).unwrap();
            let store = ChatStore::new(chats, ChatStoreOptions::default());
            let workspaces = CliWorkspaceRuntime::offline(Path::new(folder.path()).to_path_buf());
            Self { _folder: folder, store, deletion: ChatDeletionGate::default(), workspaces }
        }

        fn create(&self, workspace_id: &str) -> HostResult<Object> {
            create(&self.store, &self.workspaces, workspace_id, (None, None), &ChatCreateOptions::default())
        }

        fn go(&self, chat: &Object, to: &str, is_busy: &dyn Fn(&str) -> bool) -> HostResult<Object> {
            let chats = MovableChats { store: &self.store, deletion: &self.deletion, is_busy };
            move_empty(&chats, &self.workspaces, text(chat, "id"), to, &chat_revision(chat))
        }
    }

    fn text<'a>(chat: &'a Object, key: &str) -> &'a str {
        chat.get(key).and_then(Value::as_str).unwrap()
    }

    fn code<T: std::fmt::Debug>(refused: HostResult<T>) -> ErrorCode {
        refused.unwrap_err().code().unwrap()
    }

    #[test]
    fn a_chat_is_not_made_in_a_workspace_that_is_changing_or_gone() {
        let rig = Rig::new();
        let changing = rig.workspaces.host.mutations.begin("here").unwrap();
        assert_eq!(code(rig.create("here")), ErrorCode::RateLimited);
        assert_eq!(text(&rig.create("there").unwrap(), "workspaceId"), "there");
        changing.end();
        assert_eq!(text(&rig.create("here").unwrap(), "workspaceId"), "here");
        assert_eq!(code(rig.create("nowhere")), ErrorCode::WorkspaceUnavailable);
        assert_eq!(rig.store.list(None).unwrap().len(), 2);
    }

    #[test]
    fn a_chat_moves_only_between_workspaces_that_hold_still() {
        let rig = Rig::new();
        let chat = rig.create("here").unwrap();
        for id in ["here", "there"] {
            let changing = rig.workspaces.host.mutations.begin(id).unwrap();
            assert_eq!(code(rig.go(&chat, "there", &|_| false)), ErrorCode::RateLimited, "{id}");
            changing.end();
        }
        assert_eq!(code(rig.go(&chat, "nowhere", &|_| false)), ErrorCode::WorkspaceUnavailable);
        assert_eq!(code(rig.go(&chat, "there", &|_| true)), ErrorCode::OperationInProgress);

        // A reply that started while the move began, and a chat that is being deleted.
        let asked = Cell::new(0);
        let late = |_: &str| asked.replace(asked.get() + 1) > 0;
        assert_eq!(code(rig.go(&chat, "there", &late)), ErrorCode::OperationInProgress);
        let deleting = rig.deletion.begin(text(&chat, "id")).unwrap();
        assert_eq!(code(rig.go(&chat, "there", &|_| false)), ErrorCode::OperationInProgress);
        deleting.release();

        // No refusal left anything held: the move works now, and its old revision is spent.
        let moved = rig.go(&chat, "there", &|_| false).unwrap();
        assert_eq!(text(&moved, "workspaceId"), "there");
        assert_eq!(code(rig.go(&chat, "here", &|_| false)), ErrorCode::RevisionConflict);
        assert_eq!(text(&rig.store.get(text(&chat, "id")).unwrap().unwrap(), "workspaceId"), "there");
    }

    /// A change that begins after the workspace let the chat in still wins.
    #[test]
    fn a_change_that_begins_meanwhile_refuses_the_chat() {
        let rig = Rig::new();
        let held = hold(&rig.workspaces, &["there", "here", "there"]).unwrap();
        assert_eq!(held.admissions.len(), 2);
        assert!(!held.changed());
        let changing = rig.workspaces.host.mutations.begin("here").unwrap();
        assert!(held.changed());
        drop((held, changing));
        // Nothing is left for a change to wait for.
        rig.workspaces.host.operations.cancel_and_settle("here", None, Some(std::time::Duration::ZERO)).unwrap();
        assert!(hold(&rig.workspaces, &["here"]).is_ok());
    }
}
