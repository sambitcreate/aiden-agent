//! v0.75 (#1171): on the server too, a chat whose file read is stuck gets no second one until it
//! ends, and every other chat reads on. The stuck read is one this test starts for the chat in the
//! pool the server's own tools use.

use std::sync::mpsc;
use std::time::Duration;

use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::json;
use aiden_tools::foreground::{FOREGROUND_STALLED, foreground_reads};

use crate::revocation::pair_device;
use crate::support::{Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

async fn new_chat(served: &Served, credential: &str, key: &str) -> String {
    let created =
        served.client.post(&format!("{API}/chats"), credential, key, &json!({"workspaceId": WORKSPACE_ID})).await;
    assert_eq!(created.status, 201);
    text(&created.json(), "id")
}

/// One phone turn that reads `note.txt`; what the read gave the model.
async fn read_note(served: &Served, credential: &str, chat_id: &str, prompt: &str, key: &str) -> String {
    let read = ScriptedCall {
        name: "read_file".to_owned(),
        arguments: json!({ "path": "note.txt" }).as_object().cloned().unwrap(),
    };
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls: vec![read], final_text: "Done.".to_owned() };
    let scripted = served.provider.enqueue_tool_scenario(scenario).unwrap();
    let turn =
        served.client.post(&format!("{API}/chats/{chat_id}/turns"), credential, key, &json!({ "text": prompt })).await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream = format!("{API}/streams/{}/events", text(&turn.json(), "streamId"));
    let ended = |t: &str| t.contains("\"type\":\"done\"") || t.contains("\"type\":\"error\"");
    let (_, body) = served.client.sse_until(&stream, credential, ended).await;
    assert!(body.contains("\"type\":\"done\""), "{body}");
    let state = scripted.state();
    assert!(state.error.is_none(), "{:?}", state.error);
    aiden_json::to_string(&state.results.first().expect("the read answered").1)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stuck_read_holds_up_only_its_own_chat() {
    let mut served = Served::start().await;
    std::fs::write(served.profile.workspace.join("note.txt"), "the note says hello").unwrap();
    let (_device, credential) = pair_device(&served, "Reads iPhone").await;
    let stuck = new_chat(&served, &credential, "reads-chat-create-0001").await;
    let other = new_chat(&served, &credential, "reads-chat-create-0002").await;

    let (release, held) = mpsc::channel::<()>();
    let owner = format!("chat:{stuck}");
    let pool = foreground_reads().clone().for_owner(Some(&owner));
    let timed_out = tokio::task::spawn_blocking(move || {
        pool.run(
            None,
            Some(Duration::from_millis(50)),
            move |_| {
                let _ended = held.recv();
                Ok(false)
            },
            || Ok(true),
        )
    });
    assert!(timed_out.await.unwrap().unwrap());

    let refused = read_note(&served, &credential, &stuck, "Read the note", "reads-turn-start-00001").await;
    assert!(refused.contains(FOREGROUND_STALLED), "{refused}");
    let healthy = read_note(&served, &credential, &other, "Read it over there", "reads-turn-start-00002").await;
    assert!(healthy.contains("the note says hello"), "{healthy}");

    drop(release);
    for _ in 0..200 {
        if foreground_reads().active() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let again = read_note(&served, &credential, &stuck, "Try it once more", "reads-turn-start-00003").await;
    assert!(again.contains("the note says hello"), "{again}");
    served.stop().await;
}
