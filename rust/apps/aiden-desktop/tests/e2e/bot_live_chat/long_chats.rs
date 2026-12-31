//! A Bot's chat that outgrows its model, through the app's own chat, runtime and hooks. Main:
//! `harness-host.ts:45-58` (Pi's compaction), `bot-extension.ts:2215-2240` (PreCompact).

use std::path::Path;

use aiden_bot_runtime::bot_session_service::{BotInputAttachment, BotSendInput};
use aiden_bot_runtime::bot_tool_assembly::bot_image_reference;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use aiden_json::json;

use super::completion_bodies;
use super::hooks::{folder, of, save_hook};
use super::limits_of_tools::give_picture_model;
use super::outside_content::{approve_peer, ask, call, create_bot, launch, open};
use super::pause_and_stop::{on_app, running};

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
    let script = app.provider.enqueue_tool_scenario(ToolScenario {
        prompt: question.to_owned(),
        calls: Vec::new(),
        final_text: answer.to_owned(),
    });
    script.expect("scripted reply");
    send_and_finish(app, question, answer.split('.').next().unwrap_or_default());
}

fn send_and_finish(app: &mut AppHarness, question: &str, shown: &str) {
    send(app, question);
    app.wait_until("the Bot's reply", |a| a.has_text_containing(shown) && !a.state().bots_ui.chat_pane.is_running());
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

/// About 7,000 tokens: the model's window is full after the fourth.
pub(super) fn long_exchange(app: &mut AppHarness, garden: usize) {
    let answer = format!("Garden {garden} is large. {}", "It has roses and pears. ".repeat(1_200));
    exchange(app, &format!("Tell me about garden {garden}"), &answer);
}

/// Long answers until the chat is shortened once.
fn talk_until_shortened(app: &mut AppHarness) {
    for garden in 0..6 {
        if summary_requests(app) == 0 {
            long_exchange(app, garden);
        }
    }
    assert_eq!(summary_requests(app), 1, "the chat was shortened");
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
        long_exchange(&mut app, garden);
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

/// v0.75.0 (bot-runtime/bot-extension.ts:2086): the first answer that goes on from a summary is
/// reminded of the language the person wrote in, and no later one
#[test]
fn a_shortened_bot_chat_is_reminded_of_the_persons_language_once() {
    const REMINDER: &str = "<aiden_reply_language>";
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    open(&mut app, BOT);
    talk_until_shortened(&mut app);
    let reminded = |app: &AppHarness| -> Vec<String> {
        let bodies = completion_bodies(app).into_iter();
        bodies.filter(|body| body.contains(REMINDER)).collect()
    };
    let first = reminded(&app);
    assert_eq!(first.len(), 1, "one run, one request");
    assert!(first[0].contains(SUMMARY));
    assert!(first[0].contains("Latest user message sample: Tell me about garden"), "{}", first[0]);
    assert!(!app.has_text_containing("Latest user message sample"), "the person does not see it");

    exchange(&mut app, "¿Cuál fue el mejor?", "El último. Tiene peras.");
    assert!(asked(&app, "¿Cuál fue el mejor?").contains(SUMMARY));
    assert_eq!(reminded(&app).len(), 1, "the next answer is not reminded again");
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
        long_exchange(&mut app, garden);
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

/// rust-only: `bot_recall` finds what the person said before the chat was shortened, though the summary
/// left it out (`bot-memory/recall.ts:7-9`)
#[test]
fn a_bot_recalls_what_its_summary_left_out() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    open(&mut app, BOT);
    exchange(&mut app, "My locker word is heron.", "Noted. It stays between us.");
    talk_until_shortened(&mut app);
    let question = "What did I tell you to keep?";
    let found = ask(&mut app, question, vec![call("bot_recall", json!({ "query": "locker" }))]);
    assert!(found[0].1.contains("My locker word is heron."), "{found:?}");
    let first = completion_bodies(&app).into_iter().find(|body| body.contains(question)).expect("the model was asked");
    assert!(!first.contains("heron"), "the model itself no longer had the word");
}

/// rust-only: a turn that is shortened while it works may still write to another Bot and file open work:
/// the message that started it counts, though the model only has its summary (`bot-peers/source.ts:32-37`,
/// `bot-open-work/provenance.ts:36-46`)
#[test]
fn a_turn_shortened_while_it_works_still_knows_who_asked() {
    const PROMPT: &str = "Read the pages, then pass them on.";
    const GO_ON: &str = "The pages are read and wait to be passed on.";
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    create_bot(&app, "bot-receiver");
    let pair = approve_peer(&app, BOT, "bot-receiver");
    app.provider.answer_tool_free_completions("Additional focus:", GO_ON, None).expect("scripted summary");
    open(&mut app, BOT);
    let folder = folder(&app, BOT);
    let page = |number: usize| format!("page-{number}.txt");
    for number in 0..8 {
        std::fs::write(folder.join(page(number)), "Roses and pears.\n".repeat(1_400)).expect("a page");
    }
    let read = |number| call("read_file", json!({ "path": page(number) }));
    let request =
        json!({ "action": "send", "peerId": pair, "kind": "request", "title": "Pages", "text": "Keep these." });
    // The model answers what it reads last: the summary, once the chat was shortened. First, because the
    // language reminder behind the summary (bot-runtime/bot-extension.ts:2102) holds the message too.
    let passing_on = ToolScenario {
        prompt: GO_ON.to_owned(),
        calls: vec![
            call("message_peer", request),
            call("open_work", json!({ "action": "add", "title": "Sort the pages" })),
        ],
        final_text: "Passed on.".to_owned(),
    };
    let passing_on = app.provider.enqueue_tool_scenario(passing_on).expect("scripted calls");
    let reading = ToolScenario {
        prompt: PROMPT.to_owned(),
        calls: (0..8).map(read).collect(),
        final_text: "All read.".to_owned(),
    };
    let reading = app.provider.enqueue_tool_scenario(reading).expect("scripted reads");
    send(&mut app, PROMPT);
    // Twelve answers of the model in one turn, too many for a single wait on a busy Mac.
    app.wait_until("the summary's request", |a| summary_requests(a) > 0);
    app.wait_until("what comes after the summary", |_| !passing_on.state().results.is_empty());
    app.wait_until("the Bot's reply", |a| {
        a.has_text_containing("Passed on.") && !a.state().bots_ui.chat_pane.is_running()
    });

    assert_eq!(summary_requests(&app), 1, "{:?}", reading.state().issued_tool_names);
    let reminder = format!("Latest user message sample: {PROMPT}");
    assert!(!asked(&app, GO_ON).replace(&reminder, "").contains(PROMPT), "the message was summarized away");
    let answers = passing_on.state().results;
    let told = |index: usize| aiden_json::to_string(&answers[index].1);
    assert!(told(0).contains("accepted"), "{answers:?}");
    let work = app.state().services.bots.runtime.open_work.tool_snapshot(BOT).expect("open work").items;
    assert!(work.iter().any(|item| item.title == "Sort the pages"), "{answers:?}");
}

/// rust-only: a Bot whose model takes no pictures can still have one looked at after its message was
/// summarized (`bot-tool-candidates.ts:157`)
#[test]
fn a_picture_from_before_a_summary_can_still_be_looked_at() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    give_picture_model(&app, BOT);
    app.provider.answer_tool_free_completions("Additional focus:", SUMMARY, None).expect("scripted summary");
    open(&mut app, BOT);
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let mut input = BotSendInput::new("Here is my cup.");
    input.attachments = vec![BotInputAttachment { mime_type: "image/png".to_owned(), data: data.to_owned() }];
    on_app(&app, async move { sessions.send(BOT, input).await }).expect("send the picture");
    app.wait_until("the reply", |a| !running(a, BOT) && !a.state().bots_ui.chat_pane.is_running());
    talk_until_shortened(&mut app);
    let question = "What colour is the cup?";
    app.provider.answer_tool_free_completions(question, "The cup is blue.", None).expect("an answer");
    let look = json!({ "imageRef": bot_image_reference(data), "question": question });
    let seen = ask(&mut app, "Look at my cup again.", vec![call("inspect_image", look)]);
    assert!(!asked(&app, "Look at my cup again.").contains("Here is my cup."), "its message was summarized");
    assert!(seen[0].1.contains("The cup is blue."), "{seen:?}");
}
