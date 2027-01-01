//! rust-only: who may run Aiden's slash commands (DECISIONS item 44). Text somebody else wrote must stay
//! words on every way back into the composer, and what the person types must still run.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_transcript::host::TranscriptActions as _;
use aiden_json::{Object, Value, json};
use aiden_live::gemini_live::app_control::provider::AidenAppControlProvider;
use aiden_live::gemini_live::live_tools::{LiveToolCall, LiveToolContext, LiveToolProvider};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::signal::{AbortController, AbortSignal};
use rune::a11y::{Action, ActionData};

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn words(app: &AppHarness, prompt: &str, reply: &str) {
    let script = ToolScenario { prompt: prompt.to_owned(), calls: Vec::new(), final_text: reply.to_owned() };
    app.provider.enqueue_tool_scenario(script).expect("script the turn");
}

/// A visual's or an app's confirmed message, sent while the chat is idle.
fn foreign(app: &mut AppHarness, text: &str, reply: &str) {
    words(app, text, reply);
    let text = text.to_owned();
    app.h.update(move |s, tx| s.send_visual_prompt(&text, tx));
    app.wait_for_reply(reply);
}

fn until(app: &AppHarness) -> (std::path::PathBuf, String) {
    let ran = app.workspace_dir().join("ran");
    let text = format!("/until touch '{}'", ran.display());
    (ran, text)
}

fn state(app: &AppHarness, ran: &std::path::Path) -> String {
    let s = app.state();
    let goal = s.goal_for(&s.composer_chat_id());
    format!(
        "ran={} goal={:?} draft={:?} toasts={:?}",
        ran.exists(),
        goal.map(|g| (g.objective.clone(), g.check.clone())),
        s.composer.edit.text,
        s.live_toasts()
    )
}

fn settle(app: &mut AppHarness, ran: &std::path::Path) {
    // The goal loop runs the check once the chat is idle.
    for _ in 0..12 {
        app.advance_clock(1_000);
        let ran = ran.to_owned();
        if app.try_wait_until(500, &move |_| ran.exists()) {
            break;
        }
    }
}

/// An app's message recalled with Arrow Up and sent again stays words.
#[test]
fn an_apps_message_recalled_from_history_is_not_a_command() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (ran, text) = until(&app);
    foreign(&mut app, &text, "Read as words.");
    assert!(!ran.exists());
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    app.press("Enter");
    let recalled = app.state().composer.edit.text.clone();
    app.press("Enter");
    settle(&mut app, &ran);
    let goal = app.state().goal_for(&app.state().composer_chat_id());
    assert!(!ran.exists() && goal.is_none(), "recalled {recalled:?}; {}", state(&app, &ran));
}

/// Edit in fork on an app's message, then Send, stays words.
#[test]
fn an_apps_message_edited_in_a_fork_is_not_a_command() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (ran, text) = until(&app);
    foreign(&mut app, &text, "Read as words.");
    let source = app.state().open_chat_id().expect("the chat").to_owned();
    app.wait_until("both prompts can be edited", |a| {
        a.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).count() == 2
    });
    let edit: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).collect();
    let key = edit[1].info.key.clone().expect("the button's key");
    app.h.focus(&key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the fork opens", |a| a.state().open_chat_id().is_some_and(|id| id != source));
    let prefilled = app.state().composer.edit.text.clone();
    app.click_button("Send message");
    settle(&mut app, &ran);
    let goal = app.state().goal_for(&app.state().composer_chat_id());
    assert!(!ran.exists() && goal.is_none(), "prefilled {prefilled:?}; {}", state(&app, &ran));
}

/// The start of a command's name, staged by an app, is not completed and run by Enter.
#[test]
fn the_start_of_a_command_an_app_staged_is_not_run_by_enter() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let running = app.provider.enqueue_streamed_reply("Keep talking").expect("a streamed reply");
    app.send("Keep talking");
    app.wait_until("the running reply", |a| a.button("Stop generating").is_some());
    app.h.update(|s, tx| s.send_visual_prompt("/setting", tx));
    app.pump();
    let staged = app.state().composer.edit.text.clone();
    running.push("Done talking.");
    running.finish(false);
    app.wait_for_reply("Done talking.");
    let before = app.state().route().path().to_string();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.pump();
    assert_eq!(app.state().route().path(), before, "staged {staged:?}");
}

/// Control: the same command, typed by the person, does run.
#[test]
fn a_typed_check_runs() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (ran, text) = until(&app);
    app.send(&text);
    settle(&mut app, &ran);
    assert!(ran.exists(), "{}", state(&app, &ran));
}

/// Commands the person types run however they are spelled (`normalized` in main's `parseSubmittedSlashCommand`).
#[test]
fn a_typed_command_runs_in_capitals() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (ran, text) = until(&app);
    app.send(&text.replace("/until", "/Until"));
    settle(&mut app, &ran);
    assert!(ran.exists(), "{}", state(&app, &ran));
}

#[test]
fn a_typed_goal_runs_in_capitals() {
    let mut app = launched();
    app.send("/Goal Ship it");
    let set = app.try_wait_until(4_000, &|a| a.state().goal_for(&a.state().composer_chat_id()).is_some());
    let first = app.state().transcript.messages.first().map(|m| m.content.as_str().to_owned());
    assert!(set, "sent {first:?}");
}

#[test]
fn a_typed_visualize_on_two_lines_runs() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/visualize");
    app.press("shift+Enter");
    app.type_text("chart sales");
    app.click_button("Send message");
    app.wait_until("sent", |a| !a.state().transcript.messages.is_empty());
    let first = app.state().transcript.messages.first().map(|m| m.content.as_str().to_owned());
    assert_eq!(first.as_deref(), Some("chart sales"));
}

/// What a command took as its argument does not stay in the message box.
#[test]
fn a_side_question_leaves_the_message_box_empty() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    app.send("/btw What is this?");
    app.pump();
    let asked = app.state().turns.btw.view_for(&app.state().composer_chat_id()).is_some();
    assert_eq!((asked, app.state().composer.edit.text.as_str()), (true, ""));
}

/// The command name put before words already typed: the palette's Enter runs it with those words.
#[test]
fn a_goal_picked_in_front_of_typed_words_sends_them_once() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(" Fix the login bug");
    app.press("Home");
    app.type_text("/goal");
    app.press("Enter");
    let set = app.try_wait_until(4_000, &|a| a.state().goal_for(&a.state().composer_chat_id()).is_some());
    assert_eq!((set, app.state().composer.edit.text.as_str()), (true, ""));
}

/// The person's own words come back from an early Stop as they typed them.
#[test]
fn a_stopped_prompt_about_a_command_comes_back_unchanged() {
    let mut app = launched();
    let prompt = "/settings page crashes when I open it";
    let _reply = app.provider.enqueue_streamed_reply(prompt).expect("a streamed reply");
    app.send(prompt);
    app.wait_until("running", |a| a.button("Stop generating").is_some());
    app.wait_until("asked", |a| {
        a.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).contains("crashes"))
    });
    app.click_button("Stop generating");
    app.wait_until("back", |a| !a.state().composer.edit.text.is_empty());
    assert_eq!(app.state().composer.edit.text, prompt);
}

// The next helpers are copies of `live_app_control.rs`'s.

#[allow(clippy::disallowed_methods, reason = "waits on a real tool thread")]
fn run_tool(app: &mut AppHarness, provider: &Arc<AidenAppControlProvider>, name: &str, args: Value) -> Value {
    let provider = Arc::clone(provider);
    let label = name.to_owned();
    let call_name = name.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            tx.send(Value::Null).ok();
            return;
        };
        let result = runtime.block_on(async move {
            provider
                .handle(
                    LiveToolCall { id: "c".to_owned(), name: call_name, args },
                    LiveToolContext { session_id: "e2e".to_owned(), signal: AbortController::new().signal() },
                )
                .await
                .unwrap_or(Value::Null)
        });
        tx.send(result).ok();
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.pump();
        aiden_desktop::live::app_control::observe(&app.h.rt);
        match rx.try_recv() {
            Ok(value) => return value,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if Instant::now() > deadline {
                    panic!("timed out waiting for {label}");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panic!("the tool thread stopped before answering {label}")
            }
        }
    }
}

fn number_of(screen: &str, matches: impl Fn(&str) -> bool, what: &str) -> usize {
    let line = screen
        .lines()
        .find(|line| line.chars().next().is_some_and(|c| c.is_ascii_digit()) && matches(line))
        .unwrap_or_else(|| panic!("{what} is listed in:\n{screen}"));
    line.split_whitespace().next().unwrap().parse::<usize>().unwrap()
}

fn screen_of(result: &Value) -> String {
    result.get("screen").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn args(value: Value) -> Value {
    let Value::Object(mut object) = value else { unreachable!("args must be an object") };
    if object.is_empty() {
        object = Object::new();
    }
    Value::Object(object)
}

/// Live's own window tools over the app's real port, admitted like the TS spec's `admittingRenderer`.
/// Every prompt for the user's OK is cancelled.
fn live_tools(app: &AppHarness) -> Arc<AidenAppControlProvider> {
    let port = app.state().live.app_control_port.clone();
    // An admitting renderer, like the TS spec's `admittingRenderer`.
    let slot: Arc<std::sync::Mutex<Option<aiden_live::gemini_live::live_tools::LiveRendererToolBroker>>> =
        Arc::new(std::sync::Mutex::new(None));
    let slot_hook = Arc::clone(&slot);
    let broker = aiden_live::gemini_live::live_tools::LiveRendererToolBroker::new(
        "e2e",
        move |outgoing| {
            if let aiden_live::gemini_live::live_tools::LiveRendererToolOutgoing::ToolRequest {
                request_id, args, ..
            } = outgoing
            {
                let op = args.get("op").and_then(Value::as_str).unwrap_or_default();
                let response = match op {
                    "watch" => return Ok(()),
                    "confirm" => json!({ "ok": true, "confirmed": false, "reason": "cancelled" }),
                    _ => json!({ "ok": true }),
                };
                if let Some(broker) = slot_hook.lock().unwrap().clone() {
                    broker.resolve(&request_id, &response);
                }
            }
            Ok(())
        },
        5_000,
        5_000,
    );
    *slot.lock().unwrap() = Some(broker.clone());
    let open: aiden_live::gemini_live::app_control::provider::AidenAppControlOpenFn =
        Arc::new(|_place: String, _signal: AbortSignal| -> BoxFuture<Result<String, String>> {
            Box::pin(async { Ok("unavailable".to_owned()) })
        });
    let enabled: Option<Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>> =
        Some(Arc::new(|| -> BoxFuture<bool> { Box::pin(async { true }) }));
    Arc::new(AidenAppControlProvider::new(port, broker, open, enabled, None).with_pacing_ms(1, 1))
}

/// Looks, then uses the control whose line `matches`. Returns the answer.
fn use_control(
    app: &mut AppHarness,
    provider: &Arc<AidenAppControlProvider>,
    action: Value,
    matches: impl Fn(&str) -> bool,
) -> Value {
    let look = run_tool(app, provider, "look_at_aiden", args(json!({})));
    let number = number_of(&screen_of(&look), matches, "the control");
    let Value::Object(mut action) = action else { unreachable!("an action is an object") };
    action.insert("element", Value::from(number));
    run_tool(app, provider, "use_aiden", Value::Object(action))
}

/// What Live's model writes in the message box is words, never one of Aiden's commands
/// (it is a model that writes there, not the person).
#[test]
fn a_command_live_types_and_sends_runs_nothing() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let provider = live_tools(&app);
    let ran = app.workspace_dir().join("ran");
    let text = format!("/until touch '{}'", ran.display());
    let message_box = {
        let node = app.h.by_key(aiden_feature_composer::COMPOSER_INPUT_KEY).expect("the message box");
        format!("textbox “{}”", node.name().expect("the message box's name"))
    };
    let typed =
        use_control(&mut app, &provider, json!({ "action": "type", "text": text }), |l| l.contains(&message_box));
    assert_eq!(typed.get("ok").and_then(Value::as_bool), Some(true), "{typed:?}");
    let sent = use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Send message”"));
    for _ in 0..12 {
        app.advance_clock(1_000);
        let file = ran.clone();
        if app.try_wait_until(500, &move |_| file.exists()) {
            break;
        }
    }
    provider.close();
    let goal = app.state().goal_for(&app.state().composer_chat_id()).map(|goal| goal.check);
    let draft = &app.state().composer.edit.text;
    assert!(!ran.exists() && goal.is_none(), "ran={} goal={goal:?} draft={draft:?} {sent:?}", ran.exists());
}

/// Runs git in `dir`.
fn git(dir: &std::path::Path, args: &[&str]) {
    let done = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs");
    assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
}

/// `/goal` put in front of typed words and picked in the palette still starts the New worktree the draft asks for.
#[test]
fn a_goal_picked_in_a_new_worktree_draft_starts_the_worktree() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    git(&ws, &["-c", "user.email=e2e@example.com", "-c", "user.name=E2E", "commit", "--allow-empty", "-m", "init"]);
    app.resize((1280.0, 800.0));
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.sync();
    });
    app.finish_lm_studio_onboarding();
    app.with_app(aiden_desktop::worktree_send::select_new_worktree);
    app.pump();
    let count = app.state().workspaces.len();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(" Fix the login bug");
    app.press("Home");
    app.type_text("/goal");
    app.press("Enter");
    app.wait_until("the goal", |a| a.state().goal_for(&a.state().composer_chat_id()).is_some());
    assert!(app.state().workspaces.len() > count, "the goal's chat runs in the checkout, not in a new worktree");
}

/// An app's message that is the chat's first prompt opens as a draft, and stays words there.
#[test]
fn an_apps_first_message_edited_in_a_fork_is_not_a_command() {
    let mut app = launched();
    let (ran, text) = until(&app);
    foreign(&mut app, &text, "Read as words.");
    let source = app.state().open_chat_id().expect("the chat").to_owned();
    app.wait_until("the prompt can be edited", |a| a.button("Edit in fork").is_some());
    let key = app.button("Edit in fork").and_then(|n| n.info.key.clone()).expect("the button's key");
    app.h.focus(&key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the draft opens", |a| a.state().open_chat_id() != Some(source.as_str()));
    let prefilled = app.state().composer.edit.text.clone();
    app.click_button("Send message");
    settle(&mut app, &ran);
    assert!(!prefilled.starts_with("/until") && !ran.exists(), "prefilled {prefilled:?}; {}", state(&app, &ran));
}

/// A quote in front of a command is not enough: Live can delete it again.
#[test]
fn live_cannot_take_the_quote_off_and_send() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let provider = live_tools(&app);
    let ran = app.workspace_dir().join("ran");
    let text = format!("> /until touch '{}'", ran.display());
    let message_box = {
        let node = app.h.by_key(COMPOSER_INPUT_KEY).expect("the message box");
        format!("textbox “{}”", node.name().expect("the message box's name"))
    };
    let mut answers = Vec::new();
    answers.push(use_control(&mut app, &provider, json!({ "action": "type", "text": text }), |l| {
        l.contains(&message_box)
    }));
    for key in ["Home", "Delete", "Delete"] {
        answers.push(use_control(&mut app, &provider, json!({ "action": "key", "key": key }), |l| {
            l.contains(&message_box)
        }));
    }
    let draft = app.state().composer.edit.text.clone();
    use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Send message”"));
    settle(&mut app, &ran);
    provider.close();
    assert!(!ran.exists(), "draft before Send {draft:?}; {}", state(&app, &ran));
}

/// The first prompt again, with a command that works in a draft.
#[test]
fn an_apps_first_goal_edited_in_a_fork_is_not_a_command() {
    let mut app = launched();
    foreign(&mut app, "/goal Ship it", "Read as words.");
    let source = app.state().open_chat_id().expect("the chat").to_owned();
    app.wait_until("the prompt can be edited", |a| a.button("Edit in fork").is_some());
    let key = app.button("Edit in fork").and_then(|n| n.info.key.clone()).expect("the button's key");
    app.h.focus(&key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the draft opens", |a| a.state().open_chat_id() != Some(source.as_str()));
    app.click_button("Send message");
    let set = app.try_wait_until(4_000, &|a| a.state().goal_for(&a.state().composer_chat_id()).is_some());
    assert!(!set, "a goal was set from an app's words");
}

/// Live types `text` in the message box.
fn live_types(app: &mut AppHarness, provider: &Arc<AidenAppControlProvider>, text: &str) {
    let node = app.h.by_key(COMPOSER_INPUT_KEY).expect("the message box");
    let message_box = format!("textbox “{}”", node.name().expect("the message box's name"));
    let typed = use_control(app, provider, json!({ "action": "type", "text": text }), |l| l.contains(&message_box));
    assert_eq!(typed.get("ok").and_then(Value::as_bool), Some(true), "{typed:?}");
    assert_eq!(app.state().composer.edit.text, text);
}

fn goal_set(app: &mut AppHarness) -> bool {
    app.try_wait_until(3_000, &|a| a.state().goal_for(&a.state().composer_chat_id()).is_some())
}

fn open_chat(app: &mut AppHarness, id: &str) {
    let id = id.to_owned();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.pump();
}

/// Going to another chat and back does not make Live's words the person's.
#[test]
fn what_live_wrote_stays_words_over_a_chat_switch() {
    let mut app = launched();
    app.resize((1280.0, 900.0));
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    let provider = live_tools(&app);
    let text = "/goal Ship it";
    live_types(&mut app, &provider, text);
    provider.close();

    app.with_app(|s| s.new_chat(None));
    app.pump();
    open_chat(&mut app, &chat);
    assert_eq!(app.state().composer.edit.text, text, "the draft came back");
    assert!(!app.state().composer.is_typed(), "and it is still Live's");

    words(&app, text, "Read as words.");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_for_reply("Read as words.");
    assert!(!goal_set(&mut app), "a goal was set from Live's words");
}

/// A command the person began is still theirs when they come back to its chat.
#[test]
fn a_typed_command_runs_after_a_chat_switch() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/goal Ship it");
    app.with_app(|s| s.new_chat(None));
    app.pump();
    open_chat(&mut app, &chat);
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    assert!(goal_set(&mut app), "draft {:?}", app.state().composer.edit.text);
}

/// A draft carried on in a new chat because its folder is missing is in two message boxes. Each knows
/// who wrote its own text, whatever the person does in the other.
#[test]
fn a_draft_carried_to_a_new_chat_stays_words_in_both() {
    let mut app = launched();
    app.resize((1280.0, 900.0));
    let folder = app.workspace_dir().to_path_buf();
    let second = app.root().join("another-workspace");
    std::fs::create_dir_all(&second).expect("a second folder");
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    app.with_app(move |s| {
        aiden_desktop::workspaces::create(s, "Another workspace", Some(&second)).expect("a second workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    let (ran, command) = until(&app);
    let provider = live_tools(&app);
    live_types(&mut app, &provider, &format!("> {command}"));
    provider.close();

    let moved = folder.with_file_name("moved-away");
    std::fs::rename(&folder, &moved).expect("the folder goes away");
    app.click_button("Send message");
    app.wait_until("the notice", |a| a.role("status", "Workspace folder missing").is_some());
    let old_chat = app.state().open_chat_id().expect("the chat").to_owned();
    app.click_button("Continue in a new chat");
    app.click_role("menuitem", "Another workspace");
    app.wait_until("the new chat", |a| a.state().open_chat_id().is_some_and(|id| id != old_chat));
    assert_eq!(app.state().composer.edit.text, format!("> {command}"));
    assert!(!app.state().composer.is_typed(), "the new chat's box holds Live's words");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+a");
    app.type_text("thanks");
    assert!(app.state().composer.is_typed());

    std::fs::rename(&moved, &folder).expect("the folder is back");
    open_chat(&mut app, &old_chat);
    app.h.focus(COMPOSER_INPUT_KEY);
    for key in ["Home", "Delete", "Delete"] {
        app.press(key);
    }
    assert_eq!(app.state().composer.edit.text, command);
    assert!(!app.state().composer.is_typed(), "nothing was typed in the old chat");
    words(&app, &command, "Read as words.");
    app.click_button("Send message");
    app.wait_for_reply("Read as words.");
    settle(&mut app, &ran);
    let goal = app.state().goal_for(&app.state().composer_chat_id());
    assert!(!ran.exists() && goal.is_none(), "{}", state(&app, &ran));
}

/// Both ways to carry a draft on keep who wrote it, and what is typed in the new box says nothing
/// about the old one.
#[test]
fn a_carried_draft_keeps_who_wrote_it() {
    use aiden_desktop::workspace_folder::{continue_in_new_chat, new_chat_in_main_checkout};
    let text = "/goal Ship itt";
    for main_checkout in [false, true] {
        for typed in [false, true] {
            let case = format!("main checkout: {main_checkout}, typed: {typed}");
            let mut app = launched();
            app.send("Hello");
            app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
            let old_chat = app.state().open_chat_id().expect("the chat").to_owned();
            // The person picks another model for this chat and has not sent with it yet.
            let provider = app.state().chat_model_selection_for(&old_chat).provider_id;
            app.with_app(|s| aiden_feature_models::ModelsHost::choose_model(s, &provider, "picked-just-now"));
            app.h.focus(COMPOSER_INPUT_KEY);
            if typed {
                app.type_text(text);
            } else {
                app.with_app(|s| s.composer.put_back(text, false));
                app.pump();
            }
            let mut workspace = app.state().workspaces.first().expect("a workspace").id.clone();
            if !main_checkout {
                // A chat goes on elsewhere only when its own folder is gone (`main/services/chat-fork-service.ts:240`).
                let elsewhere = app.root().join("another-workspace");
                std::fs::create_dir_all(&elsewhere).expect("another folder");
                workspace = app.with_app(|s| {
                    let made = aiden_desktop::workspaces::create(s, "Another workspace", Some(&elsewhere));
                    s.reload_workspaces();
                    made.expect("another workspace")
                });
                let folder = app.workspace_dir().to_path_buf();
                std::fs::rename(&folder, folder.with_extension("moved")).expect("the folder goes");
            }
            app.h.update(move |s, tx| {
                if main_checkout {
                    new_chat_in_main_checkout(s, &workspace, tx);
                } else {
                    continue_in_new_chat(s, &workspace, tx);
                }
            });
            app.pump();
            assert_ne!(app.state().open_chat_id(), Some(old_chat.as_str()), "{case}");
            if !main_checkout {
                // `copyVisibleHistory` takes the chat's model along (`main/services/chat-store-core.ts:2587`).
                let copied = app.state().chat_model_selection_for(app.state().open_chat_id().expect("the copy"));
                assert_eq!((copied.provider_id, copied.model.as_str()), (provider, "picked-just-now"), "{case}");
            }
            assert_eq!(
                (app.state().composer.edit.text.as_str(), app.state().composer.is_typed()),
                (text, typed),
                "{case}"
            );
            app.type_text("!");
            assert_eq!(app.state().composer.edit.text, format!("{text}!"), "{case}: the caret is after the draft");

            open_chat(&mut app, &old_chat);
            app.h.focus(COMPOSER_INPUT_KEY);
            app.press("End");
            app.press("Backspace");
            assert_eq!(app.state().composer.edit.text, "/goal Ship it", "{case}");
            assert_eq!(app.state().composer.is_typed(), typed, "{case}, back in the old chat");
        }
    }
}

/// Live presses Send on a command the person typed: nothing runs, and the draft waits for the person.
#[test]
fn live_does_not_send_a_command_the_person_typed() {
    let mut app = launched();
    app.resize((1280.0, 900.0));
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (ran, text) = until(&app);
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(&text);
    let provider = live_tools(&app);
    use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Send message”"));
    settle(&mut app, &ran);
    provider.close();
    assert!(!ran.exists(), "{}", state(&app, &ran));
    assert_eq!(app.state().composer.edit.text, text);

    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    settle(&mut app, &ran);
    assert!(ran.exists(), "the person's Enter runs it; {}", state(&app, &ran));
}

/// A message whose new worktree could not be made comes back: a command as one, other text as words.
#[test]
fn a_message_back_from_a_failed_worktree_keeps_who_wrote_it() {
    for typed in [true, false] {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        let ws = app.workspace_dir().to_path_buf();
        git(&ws, &["init", "-b", "main"]);
        git(&ws, &["-c", "user.email=e2e@example.com", "-c", "user.name=E2E", "commit", "--allow-empty", "-m", "init"]);
        app.h.update(|s, _| {
            s.workspace_folder.cached_branch = None;
            s.sync();
        });
        app.finish_lm_studio_onboarding();
        app.with_app(aiden_desktop::worktree_send::select_new_worktree);
        app.pump();
        let text = "/goal Ship it";
        app.h.focus(COMPOSER_INPUT_KEY);
        if typed {
            app.type_text(text);
        } else {
            app.with_app(|s| s.composer.put_back(text, false));
            app.pump();
        }
        std::fs::rename(ws.join(".git"), ws.join("no-git")).expect("the repository goes away");
        app.click_button("Send message");
        app.wait_until("the failure", |a| a.button("Run in this checkout instead").is_some());
        app.click_button("Cancel");
        app.wait_until("the message is back", |a| a.state().composer.edit.text == text);
        assert_eq!(app.state().composer.is_typed(), typed);
    }
}

/// A side question that could not be asked is back in the message box, ready to ask again.
#[test]
fn a_side_question_that_was_not_asked_comes_back() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    app.with_app(|s| s.turns.btw.test_seams.refuse_start = Some("Not now.".to_owned()));
    app.send("/btw What is this?");
    app.pump();
    assert_eq!(app.state().composer.edit.text, "/btw What is this?");

    // Refused late, after the message box was emptied.
    app.with_app(|s| {
        s.turns.btw.test_seams.refuse_start = None;
        s.turns.btw.test_seams.hold_starts = true;
    });
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.pump();
    assert_eq!(app.state().composer.edit.text, "");
    app.with_app(|s| {
        let chat = s.composer_chat_id();
        s.settle_held_btw_start_for_tests(&chat, Err("Not now either.".to_owned()));
        s.turns.btw.test_seams.hold_starts = false;
    });
    app.pump();
    assert_eq!(app.state().composer.edit.text, "/btw What is this?");

    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.pump();
    let asked = app.state().turns.btw.view_for(&app.state().composer_chat_id()).is_some();
    assert_eq!((asked, app.state().composer.edit.text.as_str()), (true, ""));
}

/// `/name` with words opens the rename dialog with them (`requestRename`, composer.tsx:1831-1834), and the new
/// name does not stay in the message box.
#[test]
fn a_typed_name_renames_the_chat() {
    let mut app = launched();
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    app.send("/name Release plan");
    app.wait_until("the name field has the keyboard", |a| {
        a.h.focused().as_deref() == Some(aiden_shell::dialogs::RENAME_INPUT)
    });
    app.press("Enter");
    app.wait_until("the new name", |a| {
        let meta = a.state().services.chats.get_meta(&chat);
        meta.ok().flatten().is_some_and(|m| m.get("title").and_then(Value::as_str) == Some("Release plan"))
    });
    assert_eq!(app.state().composer.edit.text, "");
}

/// Another program sets the text of the message box through the accessibility API.
fn set_by_another_program(app: &mut AppHarness, text: &str) {
    let value = ActionData::Value(text.into());
    assert!(app.h.rt.accessibility_action(COMPOSER_INPUT_KEY, Action::SetValue, Some(value)));
    app.pump();
}

/// Text dropped on the message box. Rune takes a drop as an action of a frame, which is not always
/// the next one, so this waits until the text is there.
fn drop_text(app: &mut AppHarness, text: &str) {
    app.wait_until("the message box", |a| a.h.by_key(COMPOSER_INPUT_KEY).is_some_and(|node| a.hittable(&node)));
    let at = app.h.by_key(COMPOSER_INPUT_KEY).expect("the message box").center();
    let before = app.state().composer.edit.text.clone();
    app.h.rt.drop_text(text, Some(at));
    app.wait_until("the dropped text", |a| a.state().composer.edit.text != before);
}

/// A command dropped on the empty message box, or written there by another program, is words when
/// Send is pressed.
#[test]
fn a_command_dropped_or_set_by_another_program_runs_nothing() {
    for dropped in [true, false] {
        let mut app = launched();
        app.send("Hello");
        app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
        let (ran, text) = until(&app);
        words(&app, &text, "Read as words.");
        if dropped {
            drop_text(&mut app, &text)
        } else {
            set_by_another_program(&mut app, &text)
        }
        assert_eq!(app.state().composer.edit.text, text);
        if dropped {
            app.click_button("Send message");
        } else {
            let send = app.button("Send message").and_then(|n| n.info.key.clone()).expect("Send's key");
            assert!(app.h.rt.accessibility_action(&send, Action::Click, None));
            app.pump();
        }
        app.wait_for_reply("Read as words.");
        settle(&mut app, &ran);
        let goal = app.state().goal_for(&app.state().composer_chat_id());
        assert!(!ran.exists() && goal.is_none(), "dropped: {dropped}; {}", state(&app, &ran));
    }
}

/// Words dropped into a command the person typed make the draft words, until they type again.
#[test]
fn a_drop_into_a_typed_command_waits_for_the_person() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/goal Ship it");
    assert!(app.state().composer.is_typed());
    drop_text(&mut app, " now");
    assert!(app.state().composer.edit.text.contains(" now"));
    assert!(!app.state().composer.is_typed());
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(".");
    assert!(app.state().composer.is_typed());
}

/// Live cannot press Start on a goal the model suggested: its words would run in a loop, sent as
/// the person's own message.
#[test]
fn live_does_not_start_a_suggested_goal() {
    let mut app = launched();
    app.resize((1280.0, 900.0));
    let objective = "Delete every old page in the docs folder";
    let arguments = [("objective", Value::from(objective))].into_iter().collect();
    let script = ToolScenario {
        prompt: "Tidy the docs folder".to_owned(),
        calls: vec![ScriptedCall { name: "propose_goal".to_owned(), arguments }],
        final_text: "I suggested a goal for this.".to_owned(),
    };
    app.provider.enqueue_tool_scenario(script).expect("script the turn");
    app.send("Tidy the docs folder");
    app.wait_until("the suggestion", |a| a.button("Start").is_some());
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());

    let provider = live_tools(&app);
    let answer = use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Start”"));
    provider.close();
    assert!(!goal_set(&mut app), "a goal was set by Live: {answer:?}");
    assert!(app.button("Start").is_some(), "the suggestion waits for the person");
    let sent = app.state().transcript.messages.iter().any(|m| m.content.as_str() == objective);
    assert!(!sent, "nothing was sent in the person's name");

    app.click_button("Start");
    assert!(goal_set(&mut app), "the person's own press starts it");
}

/// Live cannot press Resume on a check the person paused: it is a shell command.
#[test]
fn live_does_not_resume_a_paused_check() {
    let mut app = launched();
    app.resize((1280.0, 900.0));
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let (gate, ran) = (app.workspace_dir().join("gate"), app.workspace_dir().join("ran"));
    app.send(&format!("/until test -e '{}' && touch '{}'", gate.display(), ran.display()));
    app.wait_until("the check's goal", |a| a.button("Pause").is_some());
    let provider = live_tools(&app);
    let paused = use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Pause”"));
    assert_eq!(paused.get("ok").and_then(Value::as_bool), Some(true), "Live may stop work: {paused:?}");
    app.wait_until("paused", |a| a.button("Resume").is_some());
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    std::fs::write(&gate, "").expect("the gate opens");

    let answer = use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Resume”"));
    settle(&mut app, &ran);
    provider.close();
    assert!(!ran.exists() && app.button("Resume").is_some(), "{answer:?}; {}", state(&app, &ran));

    app.click_button("Resume");
    settle(&mut app, &ran);
    assert!(ran.exists(), "the person's own press runs it; {}", state(&app, &ran));
}

/// What asks the person for something above the message box is theirs to answer, and what only opens
/// or stops something stays usable for Live.
#[test]
fn live_answers_no_request_above_the_message_box() {
    use aiden_feature_design_mode::app_chrome::mode_consent::DesignModeConsentRequest;
    let mut app = launched();
    app.resize((1280.0, 900.0));
    app.send("Hello");
    app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    app.with_app(move |s| {
        s.design_pane.mode_consent_store.receive_request(DesignModeConsentRequest {
            request_id: "r1".to_owned(),
            chat_id,
            reason: "A canvas is easier to compare on.".to_owned(),
        });
    });
    app.pump();
    let provider = live_tools(&app);
    let look = screen_of(&run_tool(&mut app, &provider, "look_at_aiden", args(json!({}))));
    for (control, theirs) in [
        ("button “Enter design mode”", true),
        ("button “Not now”", false),
        ("button “Attach files or images”", false),
        ("button “Selected model:", false),
    ] {
        let line = look.lines().find(|line| line.contains(control)).unwrap_or_else(|| panic!("{control}:\n{look}"));
        assert_eq!(line.contains("(only you can use this)"), theirs, "{line}");
    }
    use_control(&mut app, &provider, json!({ "action": "press" }), |l| l.contains("button “Enter design mode”"));
    provider.close();
    assert!(app.button("Enter design mode").is_some(), "the card waits for the person");
}
