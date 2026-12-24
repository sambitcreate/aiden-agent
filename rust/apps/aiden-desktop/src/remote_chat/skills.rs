//! The skills a remote chat may use, read from its host (`useHostSkills` in
//! `remote-chat-view.tsx`). This computer's own skills are never read for a remote chat.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_feature_composer::HostSkillCatalog;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, HostChatCapability};
use aiden_peer::hosts::remote_host_adapter::RemoteHostAdapter;
use aiden_slash::catalog::SkillCatalogEntry;

use super::{chat_key, lock, open_binding, wake};
use crate::app::App;

/// `staleTime`.
const STALE_MS: i64 = 30_000;

/// What each remote chat's host offers it (`hostQueryKeys.skills(hostId, chatId)`).
pub(super) type HostSkills = Arc<Mutex<BTreeMap<String, SkillsRead>>>;

#[derive(Default)]
pub(super) struct SkillsRead {
    loading: bool,
    read_at: Option<i64>,
    skills: Vec<SkillCatalogEntry>,
}

/// The open remote chat's skills for the composer. `None` on a local chat, and when the host lets
/// this computer use none.
pub fn host_skills(app: &App) -> Option<HostSkillCatalog> {
    let (host_id, chat_id, adapter, ..) = open_binding(app)?;
    if !adapter.capabilities().contains(&HostChatCapability::Skills) {
        return None;
    }
    // A skill picked for one chat is never sent with another host's or chat's turn.
    let scope_id = chat_key(&host_id, &chat_id);
    let skills = lock(&app.peers.remote_ui.skills).get(&scope_id).map(|read| read.skills.clone()).unwrap_or_default();
    Some(HostSkillCatalog { scope_id, skills })
}

/// Reads the skills when they were never read or the last read is stale.
pub(super) fn read(app: &App, key: &str, chat_id: &str, adapter: &Arc<RemoteHostAdapter>) {
    let now = app.now();
    {
        let mut skills = lock(&app.peers.remote_ui.skills);
        let entry = skills.entry(key.to_owned()).or_default();
        if entry.loading || entry.read_at.is_some_and(|at| now - at < STALE_MS) {
            return;
        }
        entry.loading = true;
    }
    let skills = Arc::clone(&app.peers.remote_ui.skills);
    let reader = Arc::clone(adapter);
    let (key, chat_id) = (key.to_owned(), chat_id.to_owned());
    let done = wake(app);
    app.peers.spawn(async move {
        let found = reader.skills(&chat_id).await;
        {
            let mut map = lock(&skills);
            let entry = map.entry(key).or_default();
            entry.loading = false;
            entry.read_at = Some(now);
            // A failed read keeps what the last one found.
            if let Ok(found) = found {
                entry.skills = found;
            }
        }
        done();
    });
}
