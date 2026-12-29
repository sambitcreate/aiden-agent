//! A durable Bot on `aiden serve` whose conversation outgrows its model, or whose model fails for a while
//! (pi-durable `harness/generation.js:89-104`, `:651-677`, which main's CLI runs its Bots on).

use std::time::{Duration, Instant};

use aiden_bots::pause_store::BotPauseOrigin;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, remember};
use crate::serve_parity::support::temp_dir;

const TOO_LONG: &str =
    "This model's maximum context length is 8000 tokens. However, your messages resulted in 9000 tokens.";

async fn send(host: &Host, text: &str) -> Result<Value, String> {
    host.bots.send_durable(&host.bot_id, text, None, None).await
}

fn request(host: &Host, index: usize) -> Value {
    serde_json::from_str(&host.asked.lock().unwrap()[index]).unwrap()
}

/// About 7,500 tokens that start with `name`.
fn part(name: &str) -> String {
    format!("{name} {}", "word ".repeat(6_000))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_fills_the_model_is_summarized_and_goes_on() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    host.script([
        Reply::Say("One."),
        Reply::SayAfter("Two.", 17_000),
        Reply::Say("They told a story."),
        Reply::Say("Three."),
    ]);
    for name in ["ALPHA", "BETA"] {
        let _ = send(&host, &part(name)).await.unwrap();
    }
    assert_eq!(send(&host, &part("GAMMA")).await.unwrap()["reply"], "Three.");
    assert_eq!(host.asked(), 4, "three answers and one summary");
    let summary = request(&host, 2);
    assert!(summary["tools"].as_array().is_none_or(Vec::is_empty), "a summary calls nothing: {}", summary["tools"]);
    assert!(summary.to_string().contains("ALPHA"));
    let next = request(&host, 3).to_string();
    assert!(next.contains("They told a story.") && next.contains("GAMMA") && !next.contains("ALPHA"));

    // The summary is the Bot's own memory of the chat, also after a restart.
    let _ = host.restart().await;
    host.script([Reply::Say("Four.")]);
    assert_eq!(send(&host, "Go on.").await.unwrap()["reply"], "Four.");
    let next = request(&host, 4).to_string();
    assert!(next.contains("They told a story.") && !next.contains("ALPHA"));
    host.close().await;
}

/// v0.75.0 (bot-runtime/bot-extension.ts:2086): the summary may be in another language than the chat.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_answer_after_a_summary_is_reminded_of_the_language_once() {
    const OPENING: &str = "<aiden_reply_language>";
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([
        Reply::Say("Uno."),
        Reply::SayAfter("Dos.", 17_000),
        Reply::Say("They told a story."),
        Reply::Say("Tres."),
        Reply::Say("Cuatro."),
    ]);
    for text in ["Hola", "Sigue", "Continúa <así>"] {
        let _ = send(&host, &part(text)).await.unwrap();
    }
    assert_eq!(send(&host, "¿Y luego?").await.unwrap()["reply"], "Cuatro.");
    let asked = |index: usize| request(&host, index).to_string();
    assert!(asked(2).contains("Note and preserve the user's reply language"), "the summary keeps it");
    for before in 0..3 {
        assert!(!asked(before).contains(OPENING), "request {before}");
    }
    assert_eq!(asked(3).matches(OPENING).count(), 1);
    assert!(asked(3).contains("Latest user message sample: Continúa &lt;así&gt; word word"));
    assert!(!asked(4).contains(OPENING), "the reminder is for one answer");
    host.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_the_model_finds_too_long_goes_again_shorter_once() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([
        Reply::SayAfter("One.", 7_600),
        Reply::Refuse(400, TOO_LONG),
        Reply::Say("They began a story."),
        Reply::Say("They told a story."),
        Reply::Say("Two."),
    ]);
    let _ = send(&host, &part("ALPHA")).await.unwrap();
    assert_eq!(send(&host, "Go on.").await.unwrap()["reply"], "Two.");
    // More than the model can read at once goes to it in parts, each with the summary of those before.
    assert!(request(&host, 2).to_string().contains("ALPHA"));
    assert!(request(&host, 3).to_string().contains("They began a story."));
    let next = request(&host, 4).to_string();
    assert!(next.contains("They told a story.") && next.contains("Go on.") && !next.contains("ALPHA"));

    host.script([
        Reply::Refuse(400, TOO_LONG),
        Reply::Say("They told a story, and went on."),
        Reply::Refuse(400, TOO_LONG),
        Reply::Say("Never asked for."),
    ]);
    let answer = format!("{:?}", send(&host, "And then?").await);
    assert!(answer.contains("maximum context length"), "{answer}");
    assert_eq!(host.asked(), 8, "shortened once, then the refusal is the answer");
    host.close().await;
}

/// The note is saved once: only the request that failed goes again, not the call before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_fails_twice_is_asked_again_and_no_call_runs_twice() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([
        remember("memory", "Likes tea."),
        Reply::Refuse(500, "Internal server error"),
        Reply::Refuse(503, "Service unavailable"),
        Reply::Say("Noted."),
    ]);
    assert_eq!(send(&host, "I like tea.").await.unwrap()["reply"], "Noted.");
    assert_eq!(host.asked(), 4);
    assert_eq!(request(&host, 1)["messages"], request(&host, 3)["messages"], "the same request goes again");
    assert_eq!(std::fs::read_to_string(host.memory_file(&host.bot_id)).unwrap(), "Likes tea.");

    // What will not pass is the answer at once.
    host.script([Reply::Refuse(401, "Incorrect API key provided"), Reply::Say("Never asked for.")]);
    let answer = format!("{:?}", send(&host, "Hello").await);
    assert!(answer.contains("Incorrect API key"), "{answer}");
    assert_eq!(host.asked(), 5);
    host.close().await;
}

/// The connection breaks after the first words: the words go, and the request goes again.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_whose_connection_breaks_is_asked_for_again() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([Reply::Break("Half an"), Reply::Say("The whole answer.")]);
    assert_eq!(send(&host, "Hello").await.unwrap()["reply"], "The whole answer.");
    assert_eq!(host.asked(), 2);
    assert_eq!(request(&host, 0)["messages"], request(&host, 1)["messages"]);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_pause_and_quit_end_the_wait_for_another_try() {
    for how in ["stop", "pause", "quit"] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        host.script([Reply::Refuse(503, "Service unavailable"), Reply::Say("Never asked for.")]);
        let turn = {
            let (bots, bot_id) = (std::sync::Arc::clone(&host.bots), host.bot_id.clone());
            tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await })
        };
        host.wait_asked(1).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!turn.is_finished(), "{how}: it waits for another try");
        let ended = Instant::now();
        match how {
            "stop" => drop(host.bots.command(&["stop".into(), host.bot_id.clone()]).await.unwrap()),
            "pause" => drop(host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap()),
            _ => host.bots.stop().await,
        }
        let answer = tokio::time::timeout(Duration::from_secs(10), turn).await.expect("the turn ends").unwrap();
        assert!(ended.elapsed() < Duration::from_millis(1_500), "{how}: {:?}", ended.elapsed());
        assert!(answer.as_ref().map_or(true, |answer| answer["reply"] != "Never asked for."), "{how}: {answer:?}");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(host.asked(), 1, "{how}: nothing more goes to the model");
        host.close().await;
    }
}

/// Four pictures from before and five new ones: all five reach the model.
#[tokio::test(flavor = "multi_thread")]
async fn every_picture_of_a_new_message_reaches_the_model() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let picture = |red: u8| {
        use base64::Engine as _;
        let png = crate::serve_parity::support::make_solid_png_1x1(red, 0, 0, 255);
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        json!({ "id": format!("p{red}"), "type": "image", "name": "p.png", "mimeType": "image/png", "data": data })
    };
    let say = async |text: &str, reds: std::ops::Range<u8>| {
        let pictures = reds.map(picture).collect();
        host.bots.send_durable(&host.bot_id, text, None, Some(pictures)).await.unwrap()
    };
    host.script([Reply::Say("Four."), Reply::Say("Five.")]);
    let _ = say("The old ones.", 0..4).await;
    let _ = say("The new ones.", 4..9).await;
    let sent = host.asked.lock().unwrap()[1].clone();
    for red in 0..9 {
        let data = picture(red)["data"].as_str().unwrap().to_owned();
        assert_eq!(sent.contains(&data), red >= 4, "picture {red}");
    }
    host.close().await;
}
