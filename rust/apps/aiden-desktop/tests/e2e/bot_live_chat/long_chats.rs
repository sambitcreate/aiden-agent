//! A Bot's chat that outgrows its model, through the app's own chat, runtime and hooks. Main:
//! `harness-host.ts:45-58` (Pi's compaction), `bot-extension.ts:2215-2240` (PreCompact).

use std::path::Path;

use aiden_e2e::{AppHarness, Options};

use super::completion_bodies;
use super::hooks::{folder, of, save_hook};
use super::outside_content::{create_bot, launch, open};

const BOT: &str = "bot-long";
/// What the model answers when it is asked for a summary.
const SUMMARY: &str = "SUMMARY: the person asked about seven gardens.";

/// Saves what a hook reads, one JSON line each time, in the Bot's folder.
fn record(app: &AppHarness, event: &str, file: &str) {
    let command = format!("cat >> {file}; echo >> {file}");
    save_hook(app, of(BOT), event, None, serde_json::json!({ "command": command }));
}

fn recorded(folder: &Path, file: &str, field: &str) -> Vec<String> {
    let lines = std::fs::read_to_string(folder.join(file)).unwrap_or_default();
    lines
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("the hook's input"))
        .map(|input| input[field].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// The person asks and the Bot answers with `answer`.
fn exchange(app: &mut AppHarness, question: &str, answer: &str) {
    let script = app.provider.enqueue_tool_scenario(aiden_e2e::ToolScenario {
        prompt: question.to_owned(),
        calls: Vec::new(),
        final_text: answer.to_owned(),
    });
    script.expect("scripted reply");
    send(app, question);
    let shown = answer.split('.').next().unwrap_or_default().to_owned();
    app.wait_until("the Bot's reply", |a| a.has_text_containing(&shown) && !a.state().bots_ui.chat_pane.is_running());
}

fn send(app: &mut AppHarness, question: &str) {
    app.fill("bcp-composer", question);
    app.press("Enter");
}

fn summary_requests(app: &AppHarness) -> usize {
    completion_bodies(app).iter().filter(|body| body.contains("context summarization assistant")).count()
}

/// The last request that asked the Bot itself, with its tools.
fn asked(app: &AppHarness, question: &str) -> String {
    let bodies = completion_bodies(app);
    let asks = |body: &&String| body.contains(question) && !body.contains("context summarization assistant");
    bodies.iter().rfind(asks).expect("the model was asked").clone()
}

/// rust-only: a Bot whose model holds 32,768 tokens goes on answering far past that. Its chat is
/// shortened before the request that would not fit, its PreCompact hook runs with main's reason and
/// SessionStart follows with `compact`, and a restart reads the whole chat
#[test]
fn a_bot_goes_on_past_its_models_limit() {
    const GARDENS: usize = 7;
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    record(&app, "PreCompact", "compactions.jsonl");
    record(&app, "SessionStart", "starts.jsonl");
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    open(&mut app, BOT);
    let folder = folder(&app, BOT);
    for garden in 0..GARDENS {
        // About 7,000 tokens each: the window is full after the fourth.
        let answer = format!("Garden {garden} is large. {}", "It has roses and pears. ".repeat(1_200));
        exchange(&mut app, &format!("Tell me about garden {garden}"), &answer);
    }

    let shortened = summary_requests(&app);
    assert!(shortened >= 1, "the chat was never shortened");
    assert!(shortened < GARDENS / 2, "shortened {shortened} times for {GARDENS} answers");
    assert_eq!(recorded(&folder, "compactions.jsonl", "aiden_reason"), vec!["threshold"; shortened]);
    let starts = recorded(&folder, "starts.jsonl", "source");
    assert_eq!(starts.iter().filter(|source| *source == "compact").count(), shortened, "{starts:?}");

    let reviews = completion_bodies(&app).iter().filter(|body| body.contains("Conversation to review")).count();
    assert_eq!(reviews, shortened, "the Bot's memory is saved once before each summary");
    assert!(!app.has_text_containing(SUMMARY), "the summary is the model's, not a message of the chat");

    let last = asked(&app, &format!("Tell me about garden {}", GARDENS - 1));
    assert!(last.contains(SUMMARY), "the model reads the summary");
    assert!(!last.contains("Garden 0 is large"), "and no longer the oldest answer");
    assert!(last.contains(&format!("Garden {} is large", GARDENS - 2)), "the recent part stays as it is");
    assert!(last.contains("Reads the news."), "the Bot still knows who it is");
    let kept = (0..GARDENS).filter(|garden| last.contains(&format!("Garden {garden} is large"))).count();
    assert!(kept < 4, "{kept} long answers do not fit");

    let mut app = app.relaunch();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    open(&mut app, BOT);
    app.wait_until("the chat is back after a restart", |a| {
        a.has_text_containing(&format!("Garden {} is large", GARDENS - 1))
    });
    exchange(&mut app, "Which was the best?", "The last one. It has pears.");
    let after = asked(&app, "Which was the best?");
    assert!(after.contains(SUMMARY) && !after.contains("Garden 0 is large"), "a restart reads the shortened chat");
}

/// rust-only: the provider refuses a request as too long. The Bot shortens its chat and asks once
/// more; a second refusal is the answer, and nothing is asked again
#[test]
fn a_request_refused_as_too_long_goes_again_once() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    record(&app, "PreCompact", "compactions.jsonl");
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    open(&mut app, BOT);
    let folder = folder(&app, BOT);
    exchange(&mut app, "Tell me about garden 0", &format!("Garden 0 is large. {}", "It has roses. ".repeat(400)));

    app.provider.fail_completions("And the pears?", 1, 413).expect("scripted refusal");
    exchange(&mut app, "And the pears?", "They are ripe. All of them.");
    assert_eq!(recorded(&folder, "compactions.jsonl", "aiden_reason"), ["overflow"]);
    assert_eq!(summary_requests(&app), 1);
    let again = asked(&app, "And the pears?");
    assert!(again.contains(SUMMARY) && !again.contains("Garden 0 is large"), "what is sent again is shorter");
    assert!(!app.has_text_containing("maximum context length"), "nobody hears of the refusal");

    exchange(&mut app, "Tell me about garden 1", &format!("Garden 1 is large. {}", "It has roses. ".repeat(400)));
    app.provider.fail_completions("And the plums?", 9, 413).expect("scripted refusals");
    send(&mut app, "And the plums?");
    app.wait_until("the refusal shows", |a| {
        a.has_text_containing("maximum context length") && !a.state().bots_ui.chat_pane.is_running()
    });
    let refused = |body: &&String| body.contains("And the plums?") && !body.contains("context summarization assistant");
    assert_eq!(completion_bodies(&app).iter().filter(refused).count(), 2, "asked once more, and no loop");
    assert_eq!(recorded(&folder, "compactions.jsonl", "aiden_reason"), ["overflow", "overflow"]);
}

/// rust-only: a summary the provider refuses fails the turn, says so, and leaves the chat as it was
#[test]
fn a_failed_summary_leaves_the_bots_chat_as_it_was() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    app.provider.answer_tool_free_completions("Additional focus:", " ", Some(1)).expect("scripted empty summary");
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    for garden in 0..4 {
        let answer = format!("Garden {garden} is large. {}", "It has roses and pears. ".repeat(1_200));
        exchange(&mut app, &format!("Tell me about garden {garden}"), &answer);
        if summary_requests(&app) > 0 {
            panic!("the chat fits up to here");
        }
    }
    send(&mut app, "What about the pears?");
    app.wait_until("the failure shows", |a| {
        a.has_text_containing("Compaction failed") && !a.state().bots_ui.chat_pane.is_running()
    });
    exchange(&mut app, "And the roses?", "They are red. All of them.");
    let after = asked(&app, "And the roses?");
    assert!(after.contains(SUMMARY), "the next message shortens the chat");
    let summarized = completion_bodies(&app);
    let summarized = summarized.iter().rfind(|body| body.contains("context summarization assistant")).expect("asked");
    assert!(summarized.contains("Garden 0 is large"), "the failed summary took nothing away");
}
