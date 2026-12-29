//! The tools a chat operates this window with (`aiden_window`, `terminal_panel`, `aiden_usage`),
//! through the app's own chat and approval cards.

mod dictation;
mod other_windows;
mod tool_declarations;
mod turn_access;

use aiden_desktop::app::App;
use aiden_desktop::terminal::TERMINAL_TOGGLE_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, hold_process_seams};
use aiden_feature_approvals::{ApprovalReply, Decision};
use aiden_feature_terminal::TerminalHost as _;
use aiden_json::{Object, Value, json};
use aiden_shell_core::route::Route;

use crate::terminal::hosting::{app_executable, is_running, shells};

pub(crate) fn call(name: &str, arguments: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().cloned().unwrap_or_else(Object::new) }
}

/// Sends `prompt`, allows each approval card once, and answers with what the tools and cards said.
pub(crate) fn ask(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> (Vec<String>, Vec<String>) {
    let done = format!("Done with: {prompt}");
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: done.clone() })
        .expect("enqueue the reply");
    app.send(prompt);
    let mut cards = Vec::new();
    loop {
        app.wait_until("a card or the reply", |a| {
            a.button("Allow once").is_some() || (scenario.state().completed && a.has_text_containing(&done))
        });
        if app.button("Allow once").is_none() {
            break;
        }
        let shown: Vec<String> = app.h.elements().into_iter().filter_map(|element| element.text).collect();
        cards.push(shown.join("\n"));
        // The next call's card can take this one's place at once.
        let pending = |a: &AppHarness| a.state().approvals.pending.as_ref().map(|card| card.approval_id.clone());
        let answered = pending(app);
        app.click_button("Allow once");
        app.wait_until("the card to go", |a| pending(a).is_none_or(|next| Some(next) != answered));
    }
    app.wait_until("the turn to end", |a| a.state().turns.live.is_empty());
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    (played.results.iter().map(|(_, answer)| words(answer)).collect(), cards)
}

/// What a tool answered, without its JSON escapes.
fn words(answer: &Value) -> String {
    match answer {
        Value::String(text) => text.to_string(),
        Value::Array(parts) => parts.iter().map(|part| part.get("text").map_or_else(String::new, words)).collect(),
        other => aiden_json::to_string(other),
    }
}

fn options(permission: &str) -> Options {
    Options::default().with_workspace("Website").with_workspace("Shop").with_workspace_permission(permission)
}

fn launch(permission: &str) -> AppHarness {
    launch_with(options(permission))
}

/// The app with its terminals in the helper, as the installed one has them.
fn launch_hosted(permission: &str) -> AppHarness {
    launch_with(options(permission).with_executable(app_executable()))
}

fn launch_with(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

fn shop(app: &AppHarness) -> String {
    app.state().workspaces.iter().find(|workspace| workspace.name == "Shop").expect("Shop").id.clone()
}

fn open_chat(app: &mut AppHarness, chat_id: String) {
    app.h.update(move |s: &mut App, _| {
        s.reload_chats();
        s.navigate(Route::Chat { chat_id });
    });
    app.pump();
}

/// Opens a chat of its own in the workspace.
fn open_new_chat(app: &mut AppHarness, workspace_id: &str) {
    let chat = aiden_chats::NewChat { workspace_id: Some(workspace_id.to_owned()), ..aiden_chats::NewChat::default() };
    let chat = app.state().services.chats.create(chat).expect("a chat");
    let chat_id = chat.get("id").and_then(Value::as_str).expect("its id").to_owned();
    open_chat(app, chat_id);
}

/// The first `terminal-<n>` in `text`.
fn session_id(text: &str) -> String {
    let at = text.find("terminal-").unwrap_or_else(|| panic!("no session in {text}"));
    text[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

fn terminal(action: &str, id: &str, input: Option<&str>) -> ScriptedCall {
    let mut call = call("terminal_panel", json!({ "action": action, "sessionId": id }));
    if let Some(input) = input {
        call.arguments.insert("input", input.into());
    }
    call
}

/// rust-only: a chat opens its own terminal, types into it only once the person allows the exact
/// input, reads it back, and closes it with what runs in it
#[test]
fn a_chat_uses_a_terminal_of_its_own_and_asks_before_it_types_or_closes() {
    // Another test counts the terminals this process opens.
    let _seams = hold_process_seams();
    for app in [launch("ask"), launch_hosted("ask")] {
        use_a_terminal(app);
    }
}

fn use_a_terminal(mut app: AppHarness) {
    let (answers, cards) = ask(
        &mut app,
        "Terminal: open one.",
        vec![call("terminal_panel", json!({ "action": "list" })), call("terminal_panel", json!({ "action": "open" }))],
    );
    assert!(answers[0].contains("\"sessions\":[]") || answers[0].contains("\"sessions\": []"), "{answers:?}");
    assert!(answers[1].contains("\"opened\""), "{answers:?}");
    assert!(cards.len() <= 1, "listing needs no card: {cards:?}");
    let id = session_id(&answers[1]);
    app.wait_until("a running shell", |a| shells(a).len() == 1);
    let shell = shells(&app)[0];
    assert!(!app.state().terminal.is_open(), "the drawer stays closed");

    let (answers, cards) =
        ask(&mut app, "Terminal: say something.", vec![terminal("send", &id, Some("printf 'agent-%s\\n' here\n"))]);
    assert!(answers[0].contains("\"sent\""), "{answers:?}");
    assert_eq!(cards.len(), 1);
    assert!(cards[0].contains(&format!("Send input to workspace terminal ({id}")), "{}", cards[0]);
    assert!(cards[0].contains("agent-%s"), "the card shows the exact input: {}", cards[0]);
    app.wait_until("the command's output", |a| {
        a.state().terminal.panes[0].output_snapshot(8192).text.contains("agent-here")
    });

    let (answers, cards) = ask(
        &mut app,
        "Terminal: read and close it.",
        vec![terminal("read", &id, None), terminal("send", "terminal-99", Some("ls\n")), terminal("close", &id, None)],
    );
    assert!(answers[0].contains("agent-here"), "{answers:?}");
    assert!(answers[1].contains("does not belong to this workspace"), "{answers:?}");
    assert!(answers[2].contains("\"closed\""), "{answers:?}");
    assert!(cards.last().is_some_and(|card| card.contains(&format!("Close workspace terminal ({id}"))), "{cards:?}");
    assert!(app.state().terminal.panes.is_empty());
    app.wait_until("the shell to end", |_| {
        !aiden_worktrees::managed_worktree_session_has_members(i64::from(shell)).expect("audit")
    });
}

/// rust-only: the person is asked whether to close a busy terminal while a chat closes that same one
/// (its card can still be answered elsewhere): the question goes with it, and the window can be used again
#[test]
fn the_question_about_a_terminal_goes_when_a_chat_closes_it() {
    let _seams = hold_process_seams();
    let mut app = launch("ask");
    let (answers, _) = ask(&mut app, "Terminal: open one.", vec![call("terminal_panel", json!({ "action": "open" }))]);
    let id = session_id(&answers[0]);
    app.wait_until("a running shell", |a| shells(a).len() == 1);
    let pane = app.state().terminal.panes[0].id;
    app.with_app(|s| s.terminal.panes[0].write_input(b"sleep 300\n"));
    let busy = |s: &mut App| s.terminal.panes[0].check_foreground_command_now().as_deref() == Some("sleep");
    let shell_is_busy = (0..400).any(|_| app.with_app(busy) || app.try_wait_until(50, &|_| false));
    assert!(shell_is_busy);

    let closing = "Terminal: close it.".to_owned();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: closing.clone(),
            calls: vec![terminal("close", &id, None)],
            final_text: "Closed it.".to_owned(),
        })
        .expect("enqueue the reply");
    app.send(&closing);
    app.wait_until("the chat's card", |a| a.button("Allow once").is_some());
    app.h.update(|s, tx| s.terminal_request_close_pane(pane, "Terminal 1".to_owned(), tx));
    app.pump();
    assert!(app.button("Close terminal").is_some(), "the person is asked too");

    let approval_id = app.state().approvals.pending.as_ref().expect("the card").approval_id.clone();
    let allow = ApprovalReply { approval_id, decision: Decision::Allow, scope: None };
    app.with_app(move |s| s.decide(&allow));
    app.wait_until("the terminal to go", |a| a.state().terminal.panes.is_empty());
    app.wait_until("the turn to end", |a| a.state().turns.live.is_empty());
    assert!(app.state().terminal.pending_close.is_none());
    assert!(app.button("Close terminal").is_none(), "there is nothing left to ask about");
    app.send("Hello");
    app.wait_for_reply("Hello");
}

/// rust-only: a chat reaches only its own workspace's terminals, and one the person left in another
/// workspace is there again when they come back to it
#[test]
fn a_terminal_stays_with_its_workspace_when_the_person_opens_another() {
    let _seams = hold_process_seams();
    let mut app = launch_hosted("full");
    app.send("Hello");
    app.wait_for_reply("Hello");
    let website = app.state().transcript.chat_id.clone();
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("a shell", |a| a.state().terminal.panes.first().is_some_and(|pane| pane.shell_pid().is_some()));
    let shell = app.state().terminal.panes[0].shell_pid();

    let shop = shop(&app);
    open_new_chat(&mut app, &shop);
    app.wait_until("Shop's own terminals", |a| a.state().terminal.panes.is_empty());

    let list = || call("terminal_panel", json!({ "action": "list" }));
    let (answers, _) = ask(&mut app, "Terminal: list Shop's.", vec![list()]);
    assert!(!answers[0].contains("terminal-"), "another workspace's shell is not listed: {answers:?}");
    let (answers, _) =
        ask(&mut app, "Terminal: open Shop's.", vec![call("terminal_panel", json!({ "action": "open" }))]);
    assert!(answers[0].contains("/Shop"), "{answers:?}");

    open_chat(&mut app, website);
    app.wait_until("Website's shell again", |a| {
        a.state().terminal.panes.first().is_some_and(|pane| pane.shell_pid() == shell)
    });
    assert_eq!(app.state().terminal.panes.len(), 1);
    let (answers, _) = ask(&mut app, "Terminal: list Website's.", vec![list()]);
    assert_eq!(answers[0].matches("terminal-").count(), 1, "{answers:?}");
}

/// rust-only: main's window lets go of the terminals it shows when it goes to another workspace
/// (workspace-terminal-provider.tsx:62-91), and does not know of those a chat opened, so they stay
/// its own (terminal.ts:618): they run on, a chat still reaches them, and they end with their workspace
#[test]
fn a_chats_terminal_runs_on_behind_another_workspace() {
    let _seams = hold_process_seams();
    for mut app in [launch("full"), launch_hosted("full")] {
        app.send("Hello");
        app.wait_for_reply("Hello");
        let website = app.state().transcript.chat_id.clone();
        app.click_key(TERMINAL_TOGGLE_KEY);
        app.wait_until("the person's shell", |a| shells(a).len() == 1);
        let (answers, _) =
            ask(&mut app, "Terminal: open one.", vec![call("terminal_panel", json!({ "action": "open" }))]);
        let id = session_id(&answers[0]);
        app.wait_until("the chat's shell", |a| shells(a).len() == 2);
        let shell = shells(&app)[1];

        let shop = shop(&app);
        open_new_chat(&mut app, &shop);
        app.wait_until("Shop's own terminals", |a| a.state().terminal.panes.is_empty());
        let kept: Vec<_> = app.state().terminal.all_panes().filter_map(|pane| pane.shell_pid()).collect();
        assert_eq!(kept, [shell], "the window still has the chat's, and no longer the person's");
        assert!(is_running(shell));

        open_chat(&mut app, website);
        app.wait_until("the chat's shell again", |a| shells(a).contains(&shell));
        let (answers, _) = ask(
            &mut app,
            "Terminal: say and read.",
            vec![terminal("send", &id, Some("printf 'agent-%s\\n' here\n")), terminal("read", &id, None)],
        );
        assert!(answers[0].contains("\"sent\"") && answers[1].contains("\"output\""), "{answers:?}");

        open_new_chat(&mut app, &shop);
        app.wait_until("Shop's own terminals again", |a| a.state().terminal.panes.is_empty());
        let website = app.state().terminal.all_panes().next().expect("the chat's").workspace_id.clone();
        assert_eq!(crate::terminal::close_workspace_and_wait(&mut app, &website), Ok(()));
        assert!(!is_running(shell), "it ends with its workspace");
        assert_eq!(app.state().terminal.all_panes().count(), 0);
    }
}

/// rust-only: the terminals chats opened in every workspace count towards how many may be open, as
/// main counts those of the window (`MAX_SESSIONS_PER_WEB_CONTENTS`, terminal.ts:618)
#[test]
fn another_workspaces_terminals_count_towards_the_limit() {
    const FULL: &str = "A maximum of 8 terminal sessions can be open at once.";
    let _seams = hold_process_seams();
    let mut app = launch("full");
    let open = || call("terminal_panel", json!({ "action": "open" }));
    let (answers, _) = ask(&mut app, "Terminal: open eight.", (0..8).map(|_| open()).collect());
    assert!(answers.iter().all(|answer| answer.contains("\"opened\"")), "{answers:?}");

    let shop = shop(&app);
    open_new_chat(&mut app, &shop);
    app.wait_until("Shop's own terminals", |a| a.state().terminal.panes.is_empty());
    let (answers, _) = ask(&mut app, "Terminal: open a ninth.", vec![open()]);
    assert!(answers[0].contains(FULL), "{answers:?}");
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("why none opens", |a| a.has_text_containing(FULL));
    assert_eq!(app.state().terminal.all_panes().count(), 8);
}

/// rust-only: a chat reads the window's state, opens Quick Chat, and changes the window
#[test]
fn a_chat_controls_the_window() {
    let mut app = launch("full");
    let action = |action: &str| call("aiden_window", json!({ "action": action }));
    let (answers, _) = ask(
        &mut app,
        "Window: look, grow and open Quick Chat.",
        vec![action("get_state"), action("maximize"), action("open_quick_chat"), action("list_bot_bubbles")],
    );
    assert!(answers[0].contains("\"maximized\"") && answers[0].contains("false"), "{answers:?}");
    assert!(answers[1].contains("true"), "{answers:?}");
    assert!(answers[2].contains("\"opened\""), "{answers:?}");
    assert!(answers[3].contains("\"bubbles\""), "{answers:?}");
    assert!(app.state().shell_cores.window.maximized, "the window follows");
    assert!(app.quick_chat_visible());

    let (answers, _) = ask(&mut app, "Window: shrink and hide.", vec![action("restore"), action("minimize")]);
    assert!(answers[0].contains("false") && answers[1].contains("true"), "{answers:?}");
    assert!(!app.state().shell_cores.window.maximized);
    assert!(app.state().shell_cores.window.minimized);

    // Full screen is left alone, as the title bar's own buttons do.
    app.with_app(|s| {
        s.shell_cores.window.minimized = false;
        s.set_window_state(false, true);
    });
    let (answers, _) = ask(&mut app, "Window: in full screen.", vec![action("minimize"), action("maximize")]);
    assert!(answers[0].contains("false") && answers[1].contains("null"), "{answers:?}");
    assert!(!app.state().shell_cores.window.minimized);

    // With app control off a chat may look, not change.
    app.with_app(|s| {
        s.set_window_state(false, false);
        s.services.settings.set(&json!({ "appControlPolicy": "disabled" })).expect("save the setting");
        s.reload_settings();
    });
    let (answers, _) = ask(&mut app, "Window: with control off.", vec![action("get_state"), action("maximize")]);
    assert!(answers[0].contains("\"state\""), "{answers:?}");
    assert!(!app.state().shell_cores.window.maximized, "{answers:?}");
}

/// rust-only: a chat reads what it and this computer used and spent
#[test]
fn a_chat_reads_its_usage_and_limits() {
    let mut app = launch("full");
    app.with_app(|s| {
        s.services.settings.set(&json!({ "spendingLimits": { "chatUsd": 7.5 } })).expect("save the limit");
        s.reload_settings();
    });
    let (answers, _) =
        ask(&mut app, "Usage: what did this cost?", vec![call("aiden_usage", json!({ "range": "all" }))]);
    assert!(answers[0].contains("7.5"), "the limit in force: {answers:?}");
    assert!(answers[0].contains("botMonthSpends"), "{answers:?}");
}
