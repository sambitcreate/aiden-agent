//! Who started a chat, by the name it shows (TS `ChatLeadNames` in `chat-pane.tsx` and
//! `chat-sidebar.tsx`): another chat by its title, or a Bot by its name.

use aiden_json::Value;
use aiden_shell::host::ChatLead;

use crate::app::App;

/// A `startedBy` record with its lead's current name; `name` is `None` once the lead is gone.
pub struct ChatLeadName {
    bot: bool,
    id: String,
    name: Option<String>,
}

impl ChatLeadName {
    pub fn of(app: &App, lineage: &Value) -> Option<Self> {
        let id = |key: &str| lineage.get(key).and_then(Value::as_str).map(str::to_owned);
        if lineage.get("kind").and_then(Value::as_str) == Some("bot") {
            let id = id("botId")?;
            let name = app.services.bots.get_bot(&id).ok().flatten().map(|bot| bot.name);
            return Some(Self { bot: true, id, name });
        }
        let id = id("chatId")?;
        let meta = app.services.chats.get_meta(&id).ok().flatten();
        let name = meta.and_then(|m| m.get("title").and_then(Value::as_str).map(str::to_owned));
        Some(Self { bot: false, id, name })
    }

    #[must_use]
    pub fn lead(&self) -> ChatLead<'_> {
        if self.bot { ChatLead::Bot(self.name.as_deref()) } else { ChatLead::Chat(self.name.as_deref()) }
    }

    /// Where the lineage line goes, while the lead still exists.
    #[must_use]
    pub fn path(&self) -> Option<String> {
        self.name.as_ref()?;
        Some(if self.bot { format!("/bots/{}", self.id) } else { format!("/chat/{}", self.id) })
    }
}
