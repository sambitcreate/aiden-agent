//! Replies that wait for something the page does: the main loop goes on with other requests meanwhile
//! and answers when it is done ([`EngineManager::take_deferred`], [`EngineManager::poll_deferred`]).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cef::ImplBrowserHost;
use serde_json::{Value, json};

use super::page_icon::PendingIcon;
use super::{EngineManager, ManagedTab, PendingLoad};

/// How long a DevTools command of the host (`interact` `cdp`) may take.
const COMMAND_LIMIT: Duration = Duration::from_secs(10);

/// What the request just handled waits for.
pub enum Deferred {
    /// A navigation, reload or history step.
    Load(PendingLoad),
    /// A DevTools command: emptying a large cache takes seconds.
    Command(PendingCommand),
    /// The picture of a page's icon.
    Icon(PendingIcon),
}

type Replies = Arc<Mutex<HashMap<i32, Result<Value, String>>>>;

/// A DevTools command on its way.
pub struct PendingCommand {
    id: i32,
    tab_id: String,
    method: String,
    replies: Replies,
    deadline: Instant,
}

impl PendingCommand {
    pub(super) fn new(id: i32, tab_id: &str, method: &str, tab: &ManagedTab) -> Self {
        Self {
            id,
            tab_id: tab_id.to_owned(),
            method: method.to_owned(),
            replies: Arc::clone(&tab.cdp_replies),
            deadline: Instant::now() + COMMAND_LIMIT,
        }
    }

    /// The reply, once there is one; `open` says whether its tab still is.
    fn settled(&self, open: bool, now: Instant) -> Option<Result<Value, String>> {
        if let Some(reply) = self.replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id) {
            return Some(reply);
        }
        if !open {
            return Some(Err(format!("Tab {} closed", self.tab_id)));
        }
        (now >= self.deadline).then(|| Err(format!("CDP {} timed out", self.method)))
    }
}

impl EngineManager {
    /// Sends a DevTools command to the page, or to a flattened child session; its reply comes under
    /// the returned id.
    pub(super) fn send_cdp(
        &self,
        tab: &ManagedTab,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<i32, String> {
        let id = self.next_cdp_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session.filter(|s| !s.is_empty()) {
            message["sessionId"] = json!(session);
        }
        if tab.host.send_dev_tools_message(Some(message.to_string().as_bytes())) != 1 {
            return Err("DevTools message rejected by browser host".to_owned());
        }
        Ok(id)
    }

    /// The commands that were answered, ran out of time or lost their tab.
    pub(super) fn poll_commands(&mut self) -> Vec<(u64, Result<Value, String>)> {
        let now = Instant::now();
        let mut done = Vec::new();
        let tabs = &self.tabs;
        self.pending_commands.retain(|(request, command)| {
            let Some(reply) = command.settled(tabs.contains_key(&command.tab_id), now) else { return true };
            done.push((*request, reply));
            false
        });
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_ends_with_its_own_reply_its_tab_or_its_time() {
        let replies = Replies::default();
        let sent = Instant::now();
        let clear = PendingCommand {
            id: 7,
            tab_id: "tab".to_owned(),
            method: "Network.clearBrowserCache".to_owned(),
            replies: Arc::clone(&replies),
            deadline: sent + COMMAND_LIMIT,
        };
        replies.lock().unwrap().insert(8, Ok(json!("another command's")));
        assert_eq!(clear.settled(true, sent), None, "still on its way");
        assert_eq!(clear.settled(false, sent), Some(Err("Tab tab closed".to_owned())));
        // The host asks again after exactly these words (`clear_until_done` in aiden-browser).
        let late = Some(Err("CDP Network.clearBrowserCache timed out".to_owned()));
        assert_eq!(clear.settled(true, sent + COMMAND_LIMIT), late);
        replies.lock().unwrap().insert(7, Ok(json!({})));
        assert_eq!(clear.settled(true, sent + COMMAND_LIMIT), Some(Ok(json!({}))), "a reply counts to the end");
    }
}
