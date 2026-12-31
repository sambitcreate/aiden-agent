//! Which chats of a workspace exist, for the canvas's page claims.

use aiden_design_canvas::canvas_store::liveness::{ChatIndexLister, LiveChatMeta};

use super::*;

impl HostDirectory {
    /// The chats of a workspace, or why they cannot be listed (`ChatStore.list` throws in main).
    fn list_live_chats(&self, workspace_id: Option<&str>) -> Result<Vec<LiveChatMeta>, String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for chat in self.chats.values() {
            if workspace_id.is_none_or(|ws| chat.workspace_id == ws) && seen.insert(chat.id.clone()) {
                out.push(LiveChatMeta { id: chat.id.clone() });
            }
        }
        if let Some(ref store) = self.chat_store {
            for row in store.list(workspace_id).map_err(|error| error.to_string())? {
                let Some(id) = row.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let ws = aiden_chats::application::persisted_chat_workspace_id(&row);
                if workspace_id.is_none_or(|target| ws == target) && seen.insert(id.to_owned()) {
                    out.push(LiveChatMeta { id: id.to_owned() });
                }
            }
        }
        Ok(out)
    }
}

/// The app's chats as the canvas lists them (`chatStore.list`).
pub(super) struct DirectoryChatLister {
    pub(super) directory: Arc<Mutex<HostDirectory>>,
}

impl ChatIndexLister for DirectoryChatLister {
    fn list(&self, workspace_id: Option<&str>) -> BoxFuture<'_, Result<Vec<LiveChatMeta>, String>> {
        let rows = lock_unpoisoned(&self.directory).list_live_chats(workspace_id);
        Box::pin(async move { rows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_list_that_cannot_be_read_is_an_error_and_not_an_empty_list() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(tmp.path().join("chats")).expect("the chats' folder");
        let store = Arc::new(ChatStore::new(tmp.path().join("chats"), Default::default()));
        let directory =
            Arc::new(Mutex::new(HostDirectory { chat_store: Some(Arc::clone(&store)), ..HostDirectory::default() }));
        let lister = DirectoryChatLister { directory };
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        assert_eq!(runtime.block_on(lister.list(Some("ws-1"))), Ok(Vec::new()));
        // A file where the chats' folder was.
        std::fs::remove_dir_all(tmp.path().join("chats")).expect("take it away");
        std::fs::write(tmp.path().join("chats"), "").expect("in its place");
        assert!(store.list(Some("ws-1")).is_err());
        assert!(runtime.block_on(lister.list(Some("ws-1"))).is_err());
    }
}
