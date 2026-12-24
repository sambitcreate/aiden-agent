use aiden_chats::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};

use super::{SubagentTurnAudience, subagent_profile_lookup_allowed};

fn chat(store: &ChatStore, id: &str, bot_id: Option<&str>, user: aiden_json::Value) {
    store.create(NewChat { id: Some(id.to_owned()), bot_id: bot_id.map(str::to_owned), ..NewChat::default() }).unwrap();
    store.append_message(id, &user, AppendMeta::default()).unwrap();
}

/// TS llm-client resolves per-agent memory / refinements only for an ordinary attended turn:
/// a Bot chat and a woken (notice) follow-up resolve none. The follow-up is known from the
/// turn's own start options (`unattended: true`), not from a notice in the chat's history.
#[test]
fn only_attended_ordinary_chat_turns_resolve_agent_memory_and_refinements() {
    let dir = tempfile::tempdir().unwrap();
    let store = ChatStore::new(dir.path(), ChatStoreOptions::default());
    let turns = crate::turn_audience::TurnAudiences::default();
    let person = aiden_json::json!({ "id": "m-1", "role": "user", "content": "Ask a helper.", "createdAt": 1.0 });
    let woken = aiden_json::json!({
        "id": "m-1", "role": "user", "content": "A background helper ended.", "createdAt": 1.0,
        "notice": {
            "version": 1, "source": "subagent", "tone": "success",
            "title": "Background helper finished", "summary": "Tidy finished."
        }
    });
    chat(&store, "chat-person", None, person.clone());
    chat(&store, "chat-bot", Some("bot-1"), person);
    chat(&store, "chat-woken", None, woken);

    let ordinary = SubagentTurnAudience::of(&turns, &store, "chat-person");
    assert_eq!(ordinary, SubagentTurnAudience::default());
    assert!(subagent_profile_lookup_allowed(&ordinary));
    let bot = SubagentTurnAudience::of(&turns, &store, "chat-bot");
    assert!(bot.bot && !subagent_profile_lookup_allowed(&bot), "{bot:?}");
    // The person replying under a notice is an attended turn.
    let replying = SubagentTurnAudience::of(&turns, &store, "chat-woken");
    assert!(subagent_profile_lookup_allowed(&replying), "{replying:?}");
    let mut options = aiden_json::Object::new();
    options.insert("unattended", true.into());
    options.insert("allowMcpTools", false.into());
    turns.record("chat-woken", &aiden_chat_orchestration::unattended_turn::UnattendedTurn::of(&options));
    let follow_up = SubagentTurnAudience::of(&turns, &store, "chat-woken");
    assert!(follow_up.unattended && !subagent_profile_lookup_allowed(&follow_up), "{follow_up:?}");
    let assistant = SubagentTurnAudience { assistant: true, ..SubagentTurnAudience::default() };
    assert!(!subagent_profile_lookup_allowed(&assistant));
}
