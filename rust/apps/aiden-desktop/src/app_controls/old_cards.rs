//! Until replies kept their settings cards (`appPanels`), this app kept them in a file of its own.

use std::path::Path;

use aiden_chats::ChatStore;
use aiden_json::{Object, Value};
use aiden_settings_service::app_tools::AppControlPanel;

use crate::app::App;

const OLD_FILE: &str = "app-control-panels.json";
const FALLBACK: &str = "Aiden settings. Ask Aiden about these settings or use the app's Settings page.";

fn card(old: &Value) -> Option<Value> {
    let text = |key: &str| old.get(key).and_then(Value::as_str).map(str::to_owned);
    let card = AppControlPanel {
        id: text("id")?,
        topic: text("topic")?,
        workspace_id: text("workspaceId"),
        fallback: FALLBACK.to_owned(),
    };
    Some(card.to_value())
}

fn read(path: &Path) -> Result<Option<Object>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    match aiden_json::parse(&text) {
        Ok(Value::Object(chats)) => Ok(Some(chats)),
        Ok(_) => Err("it is not a list of chats".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Moves the cards of `user_data`'s old file into their chats' replies; the chats that changed. What
/// could not be moved stays in the file for the next start, and a file nobody can read stays as it is.
fn move_cards(chats: &ChatStore, user_data: &Path) -> Result<Vec<String>, String> {
    let path = user_data.join(OLD_FILE);
    let Some(old) = read(&path)? else { return Ok(Vec::new()) };
    let (mut left, mut changed) = (Object::new(), Vec::new());
    for (chat_id, listed) in &old {
        let entries = listed.as_array().map(Vec::as_slice).unwrap_or_default();
        let cards: Vec<Value> = entries.iter().filter_map(card).collect();
        match chats.add_app_panels(chat_id, &cards) {
            // The chat was deleted, and its cards with it.
            Ok(None) => {}
            Ok(Some(unplaced)) => {
                if unplaced.len() == cards.len() && !cards.is_empty() {
                    left.insert(chat_id.as_str(), listed.clone());
                } else if !cards.is_empty() {
                    changed.push(chat_id.to_owned());
                    if !unplaced.is_empty() {
                        left.insert(chat_id.as_str(), Value::Array(unplaced));
                    }
                }
            }
            Err(error) => {
                eprintln!("aiden: the settings cards of chat {chat_id} were not moved: {error}");
                left.insert(chat_id.as_str(), listed.clone());
            }
        }
    }
    if left.is_empty() {
        std::fs::remove_file(&path).map_err(|error| error.to_string())?;
    } else if left != old {
        let options = aiden_fs::WriteJson { space: Some(2), trailing_newline: true, ..Default::default() };
        aiden_fs::write_json_atomic(&path, &Value::Object(left), options).map_err(|error| error.to_string())?;
    }
    Ok(changed)
}

/// Starts [`move_cards`] beside the window.
pub fn move_old_cards(s: &App) {
    let (chats, user_data) = (s.services.chats.clone(), s.paths.user_data.clone());
    let window = s.app_proposals_service().window();
    let worker = std::thread::Builder::new().name("aiden-old-cards".to_owned()).spawn(move || {
        match move_cards(&chats, &user_data) {
            Ok(changed) if changed.is_empty() => {}
            Ok(changed) => window.post(move |s| {
                if changed.contains(&s.transcript.chat_id) {
                    s.reload_transcript();
                    s.sync();
                }
            }),
            Err(error) => eprintln!("aiden: {OLD_FILE} was not moved into the chats: {error}"),
        }
    });
    if let Err(error) = worker {
        eprintln!("aiden: {OLD_FILE} was not moved into the chats: {error}");
    }
}

#[cfg(test)]
mod tests {
    use aiden_chats::{AppendMeta, NewChat};
    use aiden_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::app_proposals::tests::test_app;

    fn chat_with_replies(s: &App, replies: usize) -> String {
        let chat = s.services.chats.create(NewChat { workspace_id: Some("default".into()), ..Default::default() });
        let chat_id = chat.unwrap().get("id").and_then(Value::as_str).unwrap().to_owned();
        for reply in 0..replies {
            let message = json!({ "role": "assistant", "content": format!("Reply {reply}") });
            s.services.chats.append_message(&chat_id, &message, AppendMeta::default()).unwrap();
        }
        chat_id
    }

    /// The ids of the cards each reply shows.
    fn shown(s: &App, chat_id: &str) -> Vec<Vec<String>> {
        let chat = s.services.chats.get(chat_id).unwrap().unwrap();
        let messages = chat.get("messages").and_then(Value::as_array).unwrap();
        let ids = |message: &Value| {
            aiden_shared::app_controls::parse_app_control_panels(message.get("appPanels"))
                .unwrap_or_default()
                .iter()
                .map(|card| card.get("id").and_then(Value::as_str).unwrap().to_owned())
                .collect()
        };
        messages.iter().map(ids).collect()
    }

    fn old_cards(ids: &[&str]) -> Value {
        Value::Array(ids.iter().map(|id| json!({ "id": *id, "topic": "memory", "workspaceId": "default" })).collect())
    }

    #[test]
    fn cards_of_the_old_file_end_up_on_the_last_replies_once() {
        let temp = TempDir::new().unwrap();
        let s = test_app(&temp);
        let (two, one, none) = (chat_with_replies(&s, 2), chat_with_replies(&s, 1), chat_with_replies(&s, 0));
        let path = s.paths.user_data.join(OLD_FILE);
        let mut old = Object::new();
        old.insert(two.as_str(), old_cards(&["a", "b", "c", "d", "e"]));
        old.insert(one.as_str(), old_cards(&["f"]));
        old.insert(none.as_str(), old_cards(&["g"]));
        old.insert("deleted", old_cards(&["h"]));
        let old = aiden_json::to_string(&Value::Object(old));
        std::fs::write(&path, &old).unwrap();

        assert_eq!(move_cards(&s.services.chats, &s.paths.user_data).unwrap(), [two.clone(), one.clone()]);
        let expected = vec![vec!["a".to_owned()], ["b", "c", "d", "e"].map(str::to_owned).to_vec()];
        assert_eq!(shown(&s, &two), expected);
        assert_eq!(shown(&s, &one), [["f"]]);
        let left = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(left.as_object().unwrap().keys().collect::<Vec<_>>(), [&none], "a card without a reply waits");

        // A start that stopped before the file was written again moves nothing twice.
        std::fs::write(&path, &old).unwrap();
        move_cards(&s.services.chats, &s.paths.user_data).unwrap();
        assert_eq!(shown(&s, &two), expected);
        let message = json!({ "role": "assistant", "content": "At last" });
        s.services.chats.append_message(&none, &message, AppendMeta::default()).unwrap();
        move_cards(&s.services.chats, &s.paths.user_data).unwrap();
        assert_eq!(shown(&s, &none), [["g"]]);
        assert!(!path.exists());
    }

    #[test]
    fn an_old_file_nobody_can_read_is_left_alone() {
        let temp = TempDir::new().unwrap();
        let s = test_app(&temp);
        let path = s.paths.user_data.join(OLD_FILE);
        for broken in ["{\"chat\": [", "[]"] {
            std::fs::write(&path, broken).unwrap();
            move_cards(&s.services.chats, &s.paths.user_data).unwrap_err();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
    }
}
