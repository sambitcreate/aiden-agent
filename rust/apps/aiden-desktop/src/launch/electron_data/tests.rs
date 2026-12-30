use aiden_testkit::TempRoot;
use aiden_testkit::electron_profile::ElectronProfile;

use super::*;

fn device(kind: &str, id: &str) -> LiveAudioDevice {
    LiveAudioDevice { kind: kind.to_owned(), device_id: id.to_owned(), label: id.to_owned() }
}

#[test]
fn unsent_messages_come_with_the_ids_this_app_gives_their_chats() {
    let root = TempRoot::new();
    ElectronProfile::recorded().write_to(root.path());
    let messages = unsent_messages(root.path());
    let words = |id: &str| messages.iter().find(|(known, _)| known == id).map(|(_, words)| words.as_str());
    assert!(words("chat-a").is_some_and(|words| words.starts_with("the latest wording\nline 0 of")));
    assert_eq!(words("chat-unicode"), Some("Grüße, 漢字 and 🎉"));
    assert_eq!(words("chat-unconfirmed"), Some("was it sent?"), "a message whose sending was never confirmed");
    assert_eq!(words("bot:bot-1"), Some("for the Bot"));
    assert_eq!(words(&crate::remote_chat::chat_key("host-studio", "chat-remote")), Some("for the other computer"));
    assert_eq!(words(&crate::remote_chat::chat_key("host-studio", "")), Some("a new chat over there"));
    assert_eq!(messages.len(), 8, "none of a deleted chat or of an unknown version: {messages:?}");
    assert!(unsent_messages(TempRoot::new().path()).is_empty(), "no Electron, no messages");
}

#[test]
fn a_device_chosen_for_live_gets_the_systems_id_and_a_missing_one_stays_missing() {
    let root = TempRoot::new();
    ElectronProfile::recorded().write_to(root.path());
    let storage = ElectronLocalStorage::read(root.path()).unwrap().unwrap();
    let chosen = |devices: Vec<LiveAudioDevice>| {
        let choices = view_choices(&storage, root.path(), || devices);
        aiden_json::parse(choices.get(LIVE_AUDIO_DEVICES_STORAGE_KEY).unwrap().as_str().unwrap()).unwrap()
    };
    let there = chosen(vec![
        device("audiooutput", "other"),
        device("audiooutput", "test-speaker"),
        device("audioinput", "test-headset"),
    ]);
    assert_eq!(there, json!({ "input": "test-headset", "output": "test-speaker" }));
    // The headset is unplugged: its choice is neither dropped nor given to another microphone.
    let gone = chosen(vec![device("audioinput", "other"), device("audiooutput", "test-speaker")]);
    let before = aiden_json::parse(storage.get(LIVE_AUDIO_DEVICES_STORAGE_KEY).unwrap()).unwrap();
    assert_eq!(gone.get("input"), before.get("input"));
    assert_eq!(gone.get("output"), Some(&Value::from("test-speaker")));
}

#[test]
fn the_systems_devices_are_only_listed_when_one_was_chosen() {
    let root = TempRoot::new();
    let chosen = json!({ "input": "default", "output": "" });
    ElectronProfile::recorded().write_to(root.path());
    let kept = live_devices(&chosen, root.path(), || panic!("nothing to look up"));
    assert_eq!(kept, json!({ "input": "default", "output": "default" }));
}
