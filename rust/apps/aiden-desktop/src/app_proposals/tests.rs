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
use crate::app::{AppEvent, UiEvent};
use crate::launch::{bootstrap, launch_env, test_profile};

pub(super) fn test_app(temp: &TempDir) -> App {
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
        permission: Some("ask".to_owned()),
        folder: folder.map(Path::to_path_buf),
        on_this_computer: true,
        audience: UnattendedTurn::default(),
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
pub(super) fn run_until(s: &mut App, done: impl Fn(&App) -> bool) {
    while !done(s) {
        let event = s.services.events.recv_timeout(Duration::from_secs(20)).expect("the window's next task");
        if let UiEvent::App(AppEvent::WindowTask(task)) = event {
            task.run(s);
        }
    }
}

/// A chat whose saved reply shows a spending card.
pub(super) fn chat_with_card(s: &mut App) -> (String, aiden_app_proposals::ProposalView) {
    let chat = s
        .services
        .chats
        .create(NewChat { workspace_id: Some("default".into()), ..Default::default() })
        .expect("a chat");
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let ask = json!({ "action": "propose_spending_limit", "chatUsd": 12.5 });
    call(s, turn(&chat_id, None), "aiden_system_proposals", ask).expect("a card");
    assert_eq!(s.owned_proposals(&chat_id), Vec::new(), "no saved message shows it yet");

    let refs = s.take_shown_proposals(&chat_id).expect("the reply's cards");
    assert_eq!(s.take_shown_proposals(&chat_id), None, "one reply keeps them");
    let reply = json!({ "role": "assistant", "content": "", "appProposals": refs });
    s.services.chats.append_message(&chat_id, &reply, AppendMeta::default()).expect("the reply");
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

    let here = names(&s, turn("chat", Some(&folder)));
    assert!(DESKTOP_ONLY_TOOL_NAMES.iter().all(|name| here.iter().any(|tool| tool == name)), "{here:?}");
    assert!(here.contains(&"aiden_git".to_owned()) && here.contains(&"pull_request".to_owned()));

    // A phone's turn declares the same tools, so its prompt stays the same, but cannot run these.
    let away = || AppToolsTurn { on_this_computer: false, ..turn("chat", Some(&folder)) };
    assert_eq!(names(&s, away()), here);
    for tool in DESKTOP_ONLY_TOOL_NAMES {
        let refused = call(&s, away(), tool, json!({ "action": "list" })).unwrap_err();
        assert!(refused.contains("only available in an attended desktop Aiden window"), "{tool}: {refused}");
    }

    // No Access keeps the folder's tools away, an excluded tool is not declared, and a Bot gets none.
    let none = names(&s, AppToolsTurn { permission: Some("none".to_owned()), ..turn("chat", Some(&folder)) });
    assert!(!none.iter().any(|tool| tool == "aiden_git" || tool == "pull_request"), "{none:?}");
    let without = UnattendedTurn { excluded_tool_names: ["aiden_bots".to_owned()].into(), ..Default::default() };
    assert!(!names(&s, AppToolsTurn { audience: without, ..turn("chat", None) }).contains(&"aiden_bots".to_owned()));
    let bot = UnattendedTurn { bot: true, ..Default::default() };
    assert_eq!(names(&s, AppToolsTurn { audience: bot, ..turn("chat", None) }), Vec::<String>::new());

    // A scheduled run gets none either: a read-only task may run in a Full access workspace.
    let run = UnattendedTurn { scheduled_run: true, ..Default::default() };
    let run = AppToolsTurn { permission: Some("full".to_owned()), audience: run, ..turn("chat", Some(&folder)) };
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

    for kind in [ProposalKind::WorkspaceRemove, ProposalKind::WorkspaceWorktreeRemove] {
        let payload = json!({ "workspaceId": "project" });
        let change = commit::Approved { kind, payload, secrets: Secrets::default(), remote: false };
        let refused = commit::apply(&mut s, &change).expect_err("refused");
        assert_eq!(refused, "Save or discard the unsaved edits to notes.md first, then remove this workspace.");
    }
    assert!(s.services.stores.get_workspace("project").unwrap().is_some());

    // The chat a tool wants to show waits as well.
    let host = Arc::clone(&s.app_proposals_service().host);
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
