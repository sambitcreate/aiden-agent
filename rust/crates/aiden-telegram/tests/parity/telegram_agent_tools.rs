//! port-of: main/services/telegram/telegram-agent-tools.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_telegram::agent_tools::build_telegram_agent_tools;
use aiden_telegram::direct_runtime::{
    TelegramDirectAttachmentInput, TelegramDirectMessageInput, TelegramDirectProfileSummary, TelegramDirectRuntime,
    TelegramDirectTargetSummary, TelegramDirectVoiceInput, TelegramThreadSelector, register_telegram_direct_runtime,
};
use async_trait::async_trait;
use serde_json::{Value, json};

#[derive(Default)]
struct RecordingDirectRuntime {
    calls: Mutex<Vec<Value>>,
}

#[async_trait]
impl TelegramDirectRuntime for RecordingDirectRuntime {
    async fn list_profiles(&self) -> Result<Vec<TelegramDirectProfileSummary>, String> {
        Ok(vec![TelegramDirectProfileSummary { name: "work".into(), has_token: true, allowed_user_id: Some(7) }])
    }

    async fn list_targets(&self, _profile: Option<&str>) -> Result<Vec<TelegramDirectTargetSummary>, String> {
        Ok(vec![TelegramDirectTargetSummary { thread_id: 9, name: "Project".into(), workspace_id: Some("w".into()) }])
    }

    async fn send_direct_message(&self, input: TelegramDirectMessageInput) -> Result<Value, String> {
        self.calls.lock().unwrap().push(json!([
            "message",
            {
                "text": input.text,
                "profile": input.profile,
                "thread": match input.thread {
                    Some(TelegramThreadSelector::Name(n)) => json!(n),
                    Some(TelegramThreadSelector::Id(id)) => json!(id),
                    None => Value::Null,
                }
            }
        ]));
        Ok(json!({ "ok": true }))
    }

    async fn send_direct_attachment(&self, input: TelegramDirectAttachmentInput) -> Result<Value, String> {
        self.calls.lock().unwrap().push(json!([
            "attachment",
            {
                "path": input.path,
                "profile": input.profile,
                "thread": match input.thread {
                    Some(TelegramThreadSelector::Name(n)) => json!(n),
                    Some(TelegramThreadSelector::Id(id)) => json!(id),
                    None => Value::Null,
                }
            }
        ]));
        Ok(json!({ "ok": true }))
    }

    async fn send_direct_voice(&self, input: TelegramDirectVoiceInput) -> Result<Value, String> {
        self.calls.lock().unwrap().push(json!([
            "voice",
            {
                "text": input.text,
                "profile": input.profile,
            }
        ]));
        Ok(json!({ "ok": true }))
    }
}

/// ts: direct Telegram tools route explicit profile and thread targets
#[tokio::test]
async fn direct_telegram_tools_route_explicit_profile_and_thread_targets() {
    let runtime = Arc::new(RecordingDirectRuntime::default());
    let _guard = register_telegram_direct_runtime(runtime.clone());

    let tools: HashMap<&'static str, _> = build_telegram_agent_tools().into_iter().map(|t| (t.name(), t)).collect();

    tools["telegram_message"]
        .execute("call", json!({ "text": "Hi", "profile": "work", "thread": "Project" }))
        .await
        .unwrap();
    tools["telegram_attach"]
        .execute("call", json!({ "path": "report.pdf", "profile": "work", "thread": 9 }))
        .await
        .unwrap();
    tools["telegram_voice"].execute("call", json!({ "text": "Done", "profile": "work" })).await.unwrap();

    assert_eq!(
        *runtime.calls.lock().unwrap(),
        vec![
            json!(["message", { "text": "Hi", "profile": "work", "thread": "Project" }]),
            json!(["attachment", { "path": "report.pdf", "profile": "work", "thread": 9 }]),
            json!(["voice", { "text": "Done", "profile": "work" }]),
        ]
    );
}

/// rust-only: the target schemas tell the model what a profile and a thread are
#[test]
fn direct_telegram_tools_describe_their_targets() {
    for tool in build_telegram_agent_tools().iter().filter(|tool| tool.name() != "telegram_help") {
        let properties = tool.parameters_schema()["properties"].clone();
        assert_eq!(properties["profile"]["description"], "Named Telegram bot profile; defaults to the active profile.");
        assert_eq!(properties["thread"]["anyOf"][0]["description"], "Case-insensitive live thread name.");
        assert_eq!(properties["thread"]["anyOf"][1]["description"], "Live Telegram thread id.");
    }
}
