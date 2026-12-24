//! `useMarkChatRead` (`renderer/lib/use-mark-chat-read.ts`) and `chats:markRead`
//! (`main/services/chat-read-markers-main.ts`): while the window is visible, the open chat is
//! marked read through its newest persisted user/assistant message in
//! `userData/chat-read-markers.json`. A reply that finishes while the window is hidden stays
//! unread until the window shows again. The Inbox's unread state and the Dock badge read the same
//! store ([`ReadMarks::store`]).

use std::path::Path;
use std::sync::Arc;

use aiden_chats::{ChatReadMarkerStore, latest_readable_message_id_by, mark_chat_read_through};
use aiden_core::Clock;
use aiden_json::Value;
use aiden_protocol::ChatRole;

use crate::app::App;
use crate::remote_api::inbox_hints::RemoteChanges;

/// The window's read-marker writer.
pub struct ReadMarks {
    /// `chatReadMarkers`: one store per window, shared with the Inbox and Dock badge.
    pub store: Arc<ChatReadMarkerStore>,
    /// `reported`: the `chatId\u{0}throughMessageId` last sent, so one view marks once.
    reported: Option<String>,
}

impl ReadMarks {
    /// The store over `<user_data>/chat-read-markers.json`.
    pub fn open(user_data: &Path, clock: Arc<dyn Clock>, changes: &RemoteChanges) -> Self {
        let store = ChatReadMarkerStore::new(user_data.to_path_buf(), Some(clock), Some(changes.chat_listener()));
        Self { store: Arc::new(store), reported: None }
    }
}

/// `latestReadableMessageId` over the open transcript's saved messages (streaming output is not
/// saved yet, so the marker never covers output the person could not see).
fn latest_readable(s: &App) -> Option<(String, String)> {
    let chat_id = s.open_chat_id()?;
    if s.chat_load_failed || s.transcript.chat_id != chat_id {
        return None;
    }
    let through = latest_readable_message_id_by(
        &s.transcript.messages,
        |message| {
            Some(match message.role {
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
                ChatRole::System => "system",
            })
        },
        |message| Some(message.id.as_str()),
    )?;
    Some((chat_id.to_owned(), through))
}

/// The effect: report the open chat read through its newest saved message while `visible`.
/// Returns whether a marker moved. A failed write is retried on the next poll (TS clears
/// `reported` when `markRead` rejects); a stale report (the message is gone) is a no-op.
pub fn tick(s: &mut App, visible: bool) -> bool {
    let Some((chat_id, through)) = latest_readable(s) else { return false };
    let key = format!("{chat_id}\u{0}{through}");
    if !visible || s.read_marks.reported.as_deref() == Some(key.as_str()) {
        return false;
    }
    s.read_marks.reported = Some(key);
    // `markChatRead`: the stored chat, so the marker uses the message's saved time and index.
    let chat = match s.services.chats.get_shared(&chat_id) {
        Ok(chat) => chat,
        Err(_) => {
            s.read_marks.reported = None;
            return false;
        }
    };
    let messages = chat.as_ref().and_then(|chat| chat.get("messages")).and_then(Value::as_array);
    let target = chat.as_ref().map(|_| (chat_id.as_str(), messages.map_or(&[][..], Vec::as_slice)));
    match mark_chat_read_through(&s.read_marks.store, target, Some(&through)) {
        Ok(changed) => changed,
        Err(_) => {
            s.read_marks.reported = None;
            false
        }
    }
}
