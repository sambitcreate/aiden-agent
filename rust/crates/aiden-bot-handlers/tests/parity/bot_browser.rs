//! port-of: main/handlers/bot-browser.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_browser::{
    BOT_BROWSER_WORKSPACE_CHANNEL, BotBrowserHandlerPort, register_bot_browser_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

struct BrowserPort {
    asked: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl BotBrowserHandlerPort for BrowserPort {
    async fn workspace(&self, bot_id: &str) -> IpcResult<Option<String>> {
        self.asked.lock().unwrap().push(bot_id.to_owned());
        Ok((bot_id == "bot:ada").then(|| "bot-home-ada".to_owned()))
    }
}

/// ts: bots:browser:workspace answers the Bot's browser workspace, null for a Bot that is gone, and refuses a bad id
#[tokio::test]
async fn bot_browser_workspace_answers_or_null_and_refuses_bad_id() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BotHandlerRegistry::new();
    register_bot_browser_handlers(&mut registry, Arc::new(BrowserPort { asked: asked.clone() }));

    assert_eq!(
        registry.invoke_live(BOT_BROWSER_WORKSPACE_CHANNEL, json!("bot:ada")).await.unwrap(),
        json!({ "workspaceId": "bot-home-ada" })
    );
    assert_eq!(registry.invoke_live(BOT_BROWSER_WORKSPACE_CHANNEL, json!("bot:gone")).await.unwrap(), Value::Null);
    for bad in [json!(""), json!("../bot"), json!(42), json!("x".repeat(161)), Value::Null] {
        let err = registry.invoke_live(BOT_BROWSER_WORKSPACE_CHANNEL, bad).await.unwrap_err();
        assert!(err.contains("Invalid bot id"), "unexpected: {err}");
    }
    assert_eq!(*asked.lock().unwrap(), vec!["bot:ada".to_owned(), "bot:gone".to_owned()]);
}
