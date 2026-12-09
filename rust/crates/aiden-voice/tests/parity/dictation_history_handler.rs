//! port-of: main/handlers/dictation-history.test.ts

use aiden_json::{Value, json};
use aiden_voice::history_store::{
    DICTATION_HISTORY_CHANNELS, DictationAudio, DictationAudioMime, audio_to_value, dispatch_dictation_history_channel,
};

fn invoke(channel: &str, main_window: bool, args: &[Value], calls: &mut Vec<String>) -> Result<Value, String> {
    dispatch_dictation_history_channel(channel, main_window, args, |ch, id, starred| match ch {
        "dictation:historyList" => Ok(json!([])),
        "dictation:historyAudio" => {
            calls.push(format!("readAudio:{}", id.unwrap()));
            Ok(audio_to_value(&DictationAudio { bytes: vec![1], mime_type: DictationAudioMime::Wav }))
        }
        "dictation:historyStar" => {
            calls.push(format!("star:{}:{}", id.unwrap(), starred.unwrap()));
            Ok(json!(true))
        }
        "dictation:historyRetry" => {
            calls.push(format!("retry:{}", id.unwrap()));
            Ok(json!("copied text"))
        }
        "dictation:historyDelete" => {
            calls.push(format!("delete:{}", id.unwrap()));
            Ok(json!(true))
        }
        "dictation:historyClear" => {
            calls.push("clear".into());
            Ok(Value::Null)
        }
        _ => Err("unknown".into()),
    })
}

/// ts: every History channel refuses a sender that is not the main window
#[test]
fn every_history_channel_refuses_sender_that_is_not_main_window() {
    let mut sorted = DICTATION_HISTORY_CHANNELS.to_vec();
    sorted.sort_unstable();
    assert_eq!(
        sorted,
        vec![
            "dictation:historyAudio",
            "dictation:historyClear",
            "dictation:historyDelete",
            "dictation:historyList",
            "dictation:historyRetry",
            "dictation:historyStar",
        ]
    );
    let mut calls = Vec::new();
    for channel in DICTATION_HISTORY_CHANNELS {
        let err = invoke(channel, false, &[json!("abc"), json!(true)], &mut calls).unwrap_err();
        assert!(err.contains("active window"), "channel {channel}: {err}");
    }
    assert!(calls.is_empty());
}

/// ts: History calls validate ids and arguments before reaching the store
#[test]
fn history_calls_validate_ids_and_arguments_before_reaching_store() {
    let mut calls = Vec::new();
    assert!(
        invoke("dictation:historyDelete", true, &[json!("../index")], &mut calls)
            .unwrap_err()
            .contains("Invalid dictation history id")
    );
    assert!(
        invoke("dictation:historyAudio", true, &[json!(42)], &mut calls)
            .unwrap_err()
            .contains("Invalid dictation history id")
    );
    assert!(
        invoke("dictation:historyStar", true, &[json!("abc"), json!("yes")], &mut calls)
            .unwrap_err()
            .contains("Invalid star")
    );
    assert!(calls.is_empty());

    assert_eq!(invoke("dictation:historyStar", true, &[json!("abc"), json!(true)], &mut calls).unwrap(), json!(true));
    assert_eq!(
        invoke("dictation:historyAudio", true, &[json!("abc")], &mut calls).unwrap(),
        json!({ "mimeType": "audio/wav", "bytes": [1] })
    );
    assert_eq!(invoke("dictation:historyRetry", true, &[json!("abc")], &mut calls).unwrap(), json!("copied text"));
    invoke("dictation:historyDelete", true, &[json!("abc")], &mut calls).unwrap();
    invoke("dictation:historyClear", true, &[], &mut calls).unwrap();
    assert_eq!(calls, vec!["star:abc:true", "readAudio:abc", "retry:abc", "delete:abc", "clear"]);
}
