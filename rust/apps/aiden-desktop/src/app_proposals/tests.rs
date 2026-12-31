//! The cards and tools over a real app on a throwaway profile.

use std::path::Path;
use std::time::Duration;

use aiden_app_proposals::{Decision, ProposalKind, ProposalStatus, RespondOptions, Secrets};
use aiden_chat_orchestration::unattended_turn::UnattendedTurn;
use aiden_chats::{AppendMeta, NewChat};
use aiden_core::{EnvSnapshot, Platform};
use aiden_feature_settings::SettingsHost as _;
use aiden_json::json;
use aiden_tools::seam::ToolCall;
use tempfile::TempDir;

use super::*;
mod answers;
mod sign_in;

use crate::app::{AppEvent, UiEvent};
use crate::launch::{bootstrap, launch_env, test_profile};

pub(crate) fn test_app(temp: &TempDir) -> App {
    crate::providers::services::install_memory_keyring_for_test();
    let paths = test_profile(temp.path());
    std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
    bootstrap(&paths).unwrap();
    App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)))
}

fn turn(chat_id: &str, folder: Option<&Path>) -> AppToolsTurn {
    AppToolsTurn {
        chat_id: chat_id.to_owned(),
        workspace_id: Some("default".to_owned()),
        permission: "ask".to_owned(),
        folder: folder.map(Path::to_path_buf),
        on_this_computer: true,
        audience: UnattendedTurn::default(),
        runs: true,
    }
}

fn names(s: &App, turn: AppToolsTurn) -> Vec<String> {
    build_app_tools(&s.app_proposals_service(), turn).iter().map(|spec| spec.name.clone()).collect()
}

fn call(s: &App, turn: AppToolsTurn, tool: &str, arguments: Value) -> Result<String, String> {
    let tools = build_app_tools(&s.app_proposals_service(), turn);
    let spec = tools.iter().find(|spec| spec.name == tool).expect("the tool");
    let answer = (spec.execute)(&ToolCall::new("call", arguments), None).map_err(|error| error.to_string())?;
    Ok(format!("{answer:?}"))
}

/// Runs the window's queued work until `done`, as its own loop would.
pub(crate) fn run_until(s: &mut App, done: impl Fn(&App) -> bool) {
    while !done(s) {
        let event = s.services.events.recv_timeout(Duration::from_secs(20)).expect("the window's next task");
        if let UiEvent::App(AppEvent::WindowTask(task)) = event {
            task.run(s);
        }
    }
}

/// A chat whose saved reply shows a spending card.
pub(super) fn chat_with_card(s: &mut App) -> (String, aiden_app_proposals::ProposalView) {
    let ask = json!({ "action": "propose_spending_limit", "chatUsd": 12.5 });
    chat_with(s, "aiden_system_proposals", ask)
}

/// A chat whose saved reply shows the one card `tool` answered `arguments` with.
fn chat_with(s: &mut App, tool: &str, arguments: Value) -> (String, aiden_app_proposals::ProposalView) {
    let chat = s
        .services
        .chats
        .create(NewChat { workspace_id: Some("default".into()), ..Default::default() })
        .expect("a chat");
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    // Off the window's thread, as in a turn: some tools ask the window what they need to know.
    let proposals = s.app_proposals_service();
    let (tools, answered) = (build_app_tools(&proposals, turn(&chat_id, None)), Arc::new(Mutex::new(None)));
    let spec = tools.into_iter().find(|spec| spec.name == tool).expect("the tool");
    let slot = Arc::clone(&answered);
    std::thread::spawn(move || {
        let answer = (spec.execute)(&ToolCall::new("call", arguments), None).map(drop).map_err(|e| e.to_string());
        proposals.host.window.post(move |_| *slot.lock().unwrap() = Some(answer));
    });
    run_until(s, |_| answered.lock().unwrap().is_some());
    answered.lock().unwrap().take().unwrap().expect("a card");
    assert_eq!(s.owned_proposals(&chat_id), Vec::new(), "no saved message shows it yet");

    let cards = s.take_reply_cards(&chat_id);
    assert!(!cards.is_empty() && s.take_reply_cards(&chat_id).is_empty(), "one reply keeps them");
    let mut reply = json!({ "role": "assistant", "content": "" });
    cards.attach(&mut reply);
    s.services.chats.append_message(&chat_id, &reply, AppendMeta::default()).expect("the reply");
    s.app_controls.proposals.refresh();
    let mut cards = s.owned_proposals(&chat_id);
    assert_eq!(cards.len(), 1);
    (chat_id, cards.remove(0))
}

pub(super) fn chat_limit(s: &App) -> Option<f64> {
    let settings = s.app_proposals_service().host.settings().unwrap();
    settings.get("spendingLimits")?.get("chatUsd")?.as_f64()
}

#[test]
fn approving_a_card_applies_its_change_once_and_declining_changes_nothing() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let status = |s: &App, chat: &str| s.owned_proposals(chat)[0].status;

    let (chat, card) = chat_with_card(&mut s);
    assert_eq!(chat_limit(&s), None, "a card changes nothing by itself");
    s.answer_proposal(&card, false);
    run_until(&mut s, |s| status(s, &chat) != ProposalStatus::Pending);
    assert_eq!((status(&s, &chat), chat_limit(&s)), (ProposalStatus::Declined, None));

    let (chat, card) = chat_with_card(&mut s);
    s.answer_proposal(&card, true);
    run_until(&mut s, |s| status(s, &chat) != ProposalStatus::Pending);
    assert_eq!((status(&s, &chat), chat_limit(&s)), (ProposalStatus::Approved, Some(12.5)));

    // The person changes it again in Settings: a second click on the old card must not undo that.
    s.save_settings(&json!({ "spendingLimits": { "chatUsd": 3 } })).unwrap();
    s.answer_proposal(&card, true);
    run_until(&mut s, |s| !s.app_controls.proposals.answering(&card.id));
    assert_eq!(chat_limit(&s), Some(3.0));
}

#[test]
fn an_approval_whose_owner_left_while_it_waited_for_the_window_changes_nothing() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let (_, card) = chat_with_card(&mut s);
    let proposals = s.app_proposals_service();
    // Here until the change reaches the window, whose thread is this one.
    let window = std::thread::current().id();
    let owner = RespondOptions::local(move || std::thread::current().id() != window);
    let answer = Arc::new(Mutex::new(None));
    let (worker, slot) = (Arc::clone(&proposals), Arc::clone(&answer));
    let decision = Decision::approve(&card.id, &card.digest);
    std::thread::spawn(move || {
        let result = worker.service.respond(decision, owner);
        worker.host.window.post(move |_| *slot.lock().unwrap() = Some(result));
    });
    run_until(&mut s, |_| answer.lock().unwrap().is_some());
    let error = answer.lock().unwrap().take().unwrap().unwrap_err();
    assert_eq!(error.message, OWNER_GONE);
    assert_eq!(chat_limit(&s), None);
    assert_eq!(proposals.service.get(&card.id).unwrap().unwrap().status, ProposalStatus::Pending);
}

#[test]
fn a_card_is_not_answered_from_a_chat_that_no_longer_shows_it() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let (_, mut card) = chat_with_card(&mut s);
    let other = s.services.chats.create(NewChat::default()).unwrap();
    card.chat_id = other.get("id").and_then(Value::as_str).unwrap().to_owned();
    s.answer_proposal(&card, true);
    assert_eq!(chat_limit(&s), None);
    assert_eq!(s.app_proposals_service().service.get(&card.id).unwrap().unwrap().status, ProposalStatus::Pending);
}

#[test]
fn each_turn_gets_the_tools_it_may_use() {
    let temp = TempDir::new().unwrap();
    let s = test_app(&temp);
    let folder = temp.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let stores = &s.app_proposals_service().host.stores;
    stores.add_folder_workspace("project", &folder, None, "ask").unwrap();
    let turn = |chat: &str, folder| AppToolsTurn { workspace_id: Some("project".to_owned()), ..turn(chat, folder) };

    let here = names(&s, turn("chat", Some(&folder)));
    assert!(DESKTOP_ONLY_TOOL_NAMES.iter().all(|name| here.iter().any(|tool| tool == name)), "{here:?}");
    assert!(here.contains(&"aiden_usage".to_owned()), "{here:?}");
    assert!(here.contains(&"aiden_git".to_owned()) && here.contains(&"pull_request".to_owned()));

    // A phone's turn declares the same tools, so its prompt stays the same, but cannot run these.
    let away = || AppToolsTurn { on_this_computer: false, ..turn("chat", Some(&folder)) };
    assert_eq!(names(&s, away()), here);
    for tool in DESKTOP_ONLY_TOOL_NAMES {
        let refused = call(&s, away(), tool, json!({ "action": "list" })).unwrap_err();
        assert!(refused.contains("only available in an attended desktop Aiden window"), "{tool}: {refused}");
    }

    let usage = call(&s, away(), "aiden_usage", json!({})).expect("usage is the same from a phone");
    assert!(usage.contains("botMonthSpends"), "{usage}");

    // A terminal needs a folder it may change.
    let offers = |turn: AppToolsTurn| names(&s, turn).contains(&"terminal_panel".to_owned());
    assert!(offers(turn("chat", Some(&folder))) && !offers(turn("chat", None)));
    let scratch = AppToolsTurn { workspace_id: Some("default".to_owned()), ..turn("chat", Some(&folder)) };
    assert!(!offers(scratch), "No workspace has no terminals");
    for permission in ["none", "read-only"] {
        let limited = AppToolsTurn { permission: permission.to_owned(), ..turn("chat", Some(&folder)) };
        assert!(!offers(limited), "{permission}");
    }

    // No Access keeps the folder's tools away, an excluded tool is not declared, and a Bot gets none.
    let none = names(&s, AppToolsTurn { permission: "none".to_owned(), ..turn("chat", Some(&folder)) });
    assert!(!none.iter().any(|tool| tool == "aiden_git" || tool == "pull_request"), "{none:?}");
    let without = UnattendedTurn { excluded_tool_names: ["aiden_bots".to_owned()].into(), ..Default::default() };
    assert!(!names(&s, AppToolsTurn { audience: without, ..turn("chat", None) }).contains(&"aiden_bots".to_owned()));
    let bot = UnattendedTurn { bot: true, ..Default::default() };
    assert_eq!(names(&s, AppToolsTurn { audience: bot, ..turn("chat", None) }), Vec::<String>::new());

    // A scheduled run gets none either: a read-only task may run in a Full access workspace.
    let run = UnattendedTurn { scheduled_run: true, ..Default::default() };
    let run = AppToolsTurn { permission: "full".to_owned(), audience: run, ..turn("chat", Some(&folder)) };
    assert_eq!(names(&s, run), Vec::<String>::new());
}

/// Nobody is asked about the edit when a card is approved, so the card waits for it.
#[test]
fn an_unsaved_file_keeps_its_workspace_and_its_chat() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let folder = temp.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let record = json!({
        "id": "project", "name": "Project", "folderPath": folder.to_string_lossy().as_ref(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    });
    s.services.stores.save_workspace(&record, None).unwrap();
    s.reload_workspaces();
    s.environment_ui.files_workspace_folder = Some(folder);
    s.environment_ui.open_file = Some("notes.md".to_owned());
    s.environment_ui.file_dirty = true;

    let host = Arc::clone(&s.app_proposals_service().host);
    let change = |kind| {
        let payload = json!({ "workspaceId": "project" });
        commit::Approved { kind, payload, secrets: Secrets::default(), remote: false }
    };
    let why = "Save or discard the unsaved edits to notes.md first, then remove this workspace.";
    for kind in [ProposalKind::WorkspaceRemove, ProposalKind::WorkspaceWorktreeRemove] {
        let answer = Arc::new(Mutex::new(None));
        let (slot, worker, removal) = (Arc::clone(&answer), Arc::clone(&host), change(kind));
        std::thread::spawn(move || {
            let asked: aiden_app_proposals::IsCurrent = Arc::new(|| true);
            let result = commit::apply_here(&worker, &removal, &asked).expect("a removal runs on the worker");
            worker.window.post(move |_| *slot.lock().unwrap() = Some(result.map(drop)));
        });
        run_until(&mut s, |_| answer.lock().unwrap().is_some());
        assert_eq!(answer.lock().unwrap().take().unwrap().expect_err("refused"), why);
    }
    assert!(s.services.stores.get_workspace("project").unwrap().is_some());

    // The chat a tool wants to show waits as well.
    let opened = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&opened);
    std::thread::spawn(move || {
        let result = host.open_chat("other".to_owned());
        host.window.post(move |_| *slot.lock().unwrap() = Some(result));
    });
    run_until(&mut s, |_| opened.lock().unwrap().is_some());
    assert_eq!(opened.lock().unwrap().take().unwrap().unwrap(), json!({ "status": "blocked" }));
    assert!(matches!(s.route(), aiden_shell_core::route::Route::Home));
}

fn git(folder: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=Aiden", "-c", "user.email=aiden@example.invalid", "-c", "commit.gpgsign=false"];
    let run = std::process::Command::new("git").current_dir(folder).args(identity).args(args).output().unwrap();
    assert!(run.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8_lossy(&run.stdout).trim().to_owned()
}

/// A repository with one pushed commit and one that is not pushed, and its remote.
fn repository(root: &Path, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let (folder, remote) = (root.join(name), root.join(format!("{name}.git")));
    std::fs::create_dir_all(&folder).unwrap();
    git(root, &["init", "--quiet", "--bare", &remote.to_string_lossy()]);
    git(&folder, &["init", "--quiet", "--initial-branch=main"]);
    git(&folder, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(&folder, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
    git(&folder, &["commit", "--quiet", "--allow-empty", "-m", "second"]);
    (folder, remote)
}

#[test]
fn an_approval_holds_only_for_the_chat_and_call_whose_card_gave_it() {
    let temp = TempDir::new().unwrap();
    let s = test_app(&temp);
    let proposals = s.app_proposals_service();
    let workspaces = &s.services.chat_workspaces;
    let push = json!({ "action": "push" });
    // Some providers use the same call ids in every chat and reply.
    let ask = |chat: &str| {
        start_tool_review(workspaces, chat, "call_0", "aiden_git");
        app_tool_approval(workspaces, chat, "call_0", "aiden_git", push.as_object().unwrap()).unwrap().unwrap()
    };
    let start = |chat: &str, folder: &Path| {
        workspaces.lock().unwrap().insert(chat.to_owned(), (chat.to_owned(), folder.to_path_buf()));
        let mut tools = build_app_tools(&proposals, turn(chat, Some(folder)));
        tools.retain(|spec| spec.name == "aiden_git");
        tools.remove(0)
    };
    let run = |tool: &aiden_tools::seam::ToolSpec| {
        (tool.execute)(&ToolCall::new("call_0", push.clone()), None).map_err(|error| error.to_string())
    };

    let (shop, shop_remote) = repository(temp.path(), "shop");
    let (site, site_remote) = repository(temp.path(), "site");
    let (in_shop, in_site) = (start("shop", &shop), start("site", &site));
    // The prompt of the running turn names its tools too.
    build_app_tools(&proposals, AppToolsTurn { runs: false, ..turn("shop", Some(&shop)) });
    let head = |folder: &Path| git(folder, &["rev-parse", "main"]);
    let (shop_card, site_card) = (ask("shop"), ask("site"));
    assert!(shop_card.contains(&head(&shop)[..12]) && site_card.contains(&head(&site)[..12]));

    git(&site, &["commit", "--quiet", "--allow-empty", "-m", "after the card"]);
    run(&in_shop).expect("the approved push");
    assert_eq!(head(&shop_remote), head(&shop));
    run(&in_site).expect_err("the card did not name this commit");
    assert_eq!(head(&site_remote), git(&site, &["rev-parse", "main~2"]), "nothing was pushed");

    // The card was good for one run.
    git(&shop, &["commit", "--quiet", "--allow-empty", "-m", "third"]);
    let spent = run(&in_shop).expect_err("a second run needs its own approval");
    assert!(spent.contains("Ask for approval again"), "{spent}");

    // What a declined card named goes with the next call of the same id, and with the turn.
    ask("shop");
    start_tool_review(workspaces, "shop", "call_0", "aiden_git");
    assert!(matches!(proposals.reviews.turn("shop").unwrap().git.take("call_0"), pins::Pinned::NotAsked));
    ask("shop");
    drop(in_shop);
    assert!(proposals.reviews.turn("shop").is_none());
    let _next = start("shop", &shop);
    assert!(matches!(proposals.reviews.turn("shop").unwrap().git.take("call_0"), pins::Pinned::NotAsked));

    // An image run is held the same way.
    let turns = ["shop", "site"].map(|chat| proposals.reviews.turn(chat).unwrap());
    let run_of = |workflow_id: &str| ports::StudioPin {
        workflow_id: workflow_id.to_owned(),
        revision: 1,
        consent_id: format!("consent-{workflow_id}"),
    };
    turns[0].studio.hold("call_0", run_of("poster"));
    turns[1].studio.hold("call_0", run_of("banner"));
    for (turn, workflow) in turns.iter().zip(["poster", "banner"]) {
        assert!(matches!(turn.studio.take("call_0"), pins::Pinned::Work(run) if run.workflow_id == workflow));
    }
}
