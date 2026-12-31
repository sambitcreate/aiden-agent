//! What answering a card does while it waits, and after it fails.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_app_proposals::ProposalView;
use aiden_core::Platform;
use aiden_mcp::secrets::{mcp_field_secret_id, parse_mcp_field_secret_record};
use aiden_remote_host::workspace_service::FolderCreationOptions;
use aiden_shell_core::route::Route;
use aiden_testkit::git::Repo;
use aiden_updater::{
    AppUpdateDriverError, AppUpdateDriverResult, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateService,
    AppUpdateServiceDeps, AppUpdaterEnvironment, CancellationToken, RuntimeProfile, UpdaterBackend, UpdaterService,
};

use super::*;

/// Approves the card and returns it as it is stored then, and what the window says is wrong.
pub(super) fn approve(s: &mut App, card: &ProposalView) -> (ProposalView, Option<String>) {
    s.answer_proposal(card, true);
    run_until(s, |s| !s.app_controls.proposals.answering(&card.id));
    let stored = s.app_proposals_service().service.get(&card.id).unwrap().unwrap();
    (stored, s.app_controls.proposals.error(&card.id))
}

fn outcome(card: &ProposalView) -> &str {
    card.outcome_message.as_deref().unwrap_or_default()
}

#[test]
fn a_new_server_never_replaces_one_saved_since_and_what_was_typed_waits_for_another_try() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let mut docs = |name: &str| {
        let ask = json!({
            "action": "propose_add", "serverId": "mcp-docs", "name": name, "transport": "stdio",
            "command": "docs-server", "secretEnvNames": ["DOCS_TOKEN"],
        });
        chat_with(&mut s, "aiden_manage_mcp", ask).1
    };
    let (mine, theirs) = (docs("Docs"), docs("Other docs"));
    let field = mine.secret_fields[0].key.clone();
    // The settings name the key; its value is only in the key store.
    let token = |s: &App| {
        let servers = s.services.mcp.configured_servers();
        let server = servers.iter().find(|server| server.id == "mcp-docs")?;
        let marker = server.env.get("DOCS_TOKEN").expect("the key's name");
        let kept = s.services.provider_services.key_store.get_key_strict(&mcp_field_secret_id(&server.id)).unwrap()?;
        let kept = parse_mcp_field_secret_record(Some(&kept)).unwrap()?;
        let entry = kept.bindings.into_values().find_map(|mut entries| entries.remove(marker))?;
        Some((server.name.clone(), entry.value))
    };

    s.app_controls.proposals.type_secret(&theirs.id, &field, "synthetic-one");
    let (saved, error) = approve(&mut s, &theirs);
    assert_eq!((saved.status, error), (ProposalStatus::Approved, None));
    // Aiden never says a server is running while its command still waits for the person.
    assert_eq!(outcome(&saved), "Saved \"Other docs\". Approve its command in Settings before it can start.");
    assert_eq!(s.app_controls.proposals.typed_secret(&theirs.id, &field), None, "an applied card keeps no secret");
    let before = token(&s);
    assert_eq!(before, Some(("Other docs".to_owned(), "synthetic-one".to_owned())));

    s.app_controls.proposals.type_secret(&mine.id, &field, "synthetic-two");
    let (refused, error) = approve(&mut s, &mine);
    assert_eq!(refused.status, ProposalStatus::Pending);
    assert!(error.is_some_and(|error| error.contains("changed after this proposal was created")));
    assert_eq!(token(&s), before, "the server saved since is untouched");
    assert_eq!(s.app_controls.proposals.typed_secret(&mine.id, &field).as_deref(), Some("synthetic-two"));

    // Once the other one is gone the same card works, without typing the secret again.
    let removal = chat_with(&mut s, "aiden_manage_mcp", json!({ "action": "propose_remove", "serverId": "mcp-docs" }));
    assert_eq!(approve(&mut s, &removal.1).0.status, ProposalStatus::Approved);
    assert_eq!(approve(&mut s, &mine).0.status, ProposalStatus::Approved);
    assert_eq!(token(&s), Some(("Docs".to_owned(), "synthetic-two".to_owned())));
}

#[test]
fn leaving_the_chat_drops_what_was_typed_on_its_cards() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let ask = json!({
        "action": "propose_add", "name": "Notion", "url": "https://mcp.notion.com/mcp",
        "secretHeaderNames": ["Authorization"],
    });
    let (chat_id, card) = chat_with(&mut s, "aiden_manage_mcp", ask);
    let field = card.secret_fields[0].key.clone();
    s.navigate(Route::Chat { chat_id: chat_id.clone() });
    s.app_controls.proposals.type_secret(&card.id, &field, "synthetic");
    s.navigate(Route::Chat { chat_id });
    assert!(s.app_controls.proposals.typed_secret(&card.id, &field).is_some(), "it is still the open chat");
    s.navigate(Route::Settings { section: None });
    assert_eq!(s.app_controls.proposals.typed_secret(&card.id, &field), None);
}

/// Git runs on the answer's own thread, which asks the window for what only it may touch. On the
/// window's thread these would wait for each other for ever.
#[test]
fn a_worktree_card_makes_and_removes_its_checkout_while_the_window_runs() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let repo = Repo::init();
    repo.write("README.md", "initial\n");
    repo.commit_all("Initial commit");
    let options = FolderCreationOptions { from_path: true, assert_current: None };
    let folder = repo.path().to_string_lossy().into_owned();
    let project = s.workspace_changes.service.create_from_folder(&folder, Some("Project"), options).unwrap();
    s.reload_workspaces();
    let id = project.get("id").and_then(Value::as_str).unwrap();

    let log = temp.path().join("worktree-setup.log");
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    s.services.worktree_setup.attach(runtime.handle().clone());
    let saved = runtime.block_on(s.hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "WorktreeSetup".to_owned(),
        matcher: None,
        handler: Some(serde_json::json!({ "type": "command", "command": format!("cat >> '{}'", log.display()) })),
        name: None,
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(saved.is_ok());

    let ask = json!({ "action": "propose_worktree_create", "workspaceId": id, "branch": "try-it", "name": "Try it" });
    let (_, card) = chat_with(&mut s, "aiden_manage_workspaces", ask);
    let (made, error) = approve(&mut s, &card);
    assert_eq!((made.status, error), (ProposalStatus::Approved, None));
    assert_eq!(outcome(&made), "Created managed git worktree \"Try it\".");
    let worktree = |s: &App| {
        let all = s.services.stores.list_workspaces().unwrap();
        all.into_iter().find(|workspace| workspace.get("name").and_then(Value::as_str) == Some("Try it"))
    };
    let saved = worktree(&s).expect("the worktree's workspace");
    let text = |name: &str| saved.get(name).and_then(Value::as_str).unwrap().to_owned();
    let checkout = std::path::PathBuf::from(text("folderPath"));
    assert!(checkout.join("README.md").is_file());
    let told = std::fs::read_to_string(&log).expect("the person's hook set it up before the card was answered");
    assert_eq!(told.matches("\"WorktreeSetup\"").count(), 1, "{told}");

    let ask = json!({ "action": "propose_worktree_remove", "workspaceId": text("id") });
    let (_, card) = chat_with(&mut s, "aiden_manage_workspaces", ask);
    let (removed, error) = approve(&mut s, &card);
    assert_eq!((removed.status, error), (ProposalStatus::Approved, None));
    assert_eq!(outcome(&removed), "Removed managed git worktree.");
    assert!(worktree(&s).is_none() && !checkout.exists());
}

/// A Linux package that is downloaded; its installer's password prompt is closed or answered.
struct Package {
    accepted: AtomicBool,
    asked: AtomicUsize,
}

impl UpdaterBackend for Package {
    fn check_for_updates(&self) -> Result<Option<AppUpdateDriverResult>, AppUpdateDriverError> {
        Ok(Some(AppUpdateDriverResult { is_update_available: true, version: "9.9.9".into() }))
    }
    fn download_update(&self, _token: &CancellationToken) -> Result<(), AppUpdateDriverError> {
        Ok(())
    }
    fn quit_and_install(&self) -> bool {
        false
    }
    fn install_update_with_relaunch(&self, _relaunch: bool) -> AppUpdateRestartResult {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.accepted.load(Ordering::SeqCst) {
            AppUpdateRestartResult::Accepted
        } else {
            AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallCancelled)
        }
    }
}

#[test]
fn a_package_update_card_stays_open_until_the_installers_password_prompt_is_answered() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    let package = Arc::new(Package { accepted: AtomicBool::new(false), asked: AtomicUsize::new(0) });
    let environment = AppUpdaterEnvironment {
        platform: Platform::Linux,
        is_packaged: true,
        runtime_profile: RuntimeProfile::Production,
        update_config_exists: true,
        linux_appimage_eligible: false,
        linux_package_eligible: true,
    };
    let backend = Arc::clone(&package);
    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: environment.clone(),
        load_backend: Arc::new(move || Arc::clone(&backend) as Arc<dyn UpdaterBackend>),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    });
    service.check_now(false).wait();
    s.services.updater = UpdaterService::with_app_service(environment, service, false);

    let (_, card) = chat_with(&mut s, "aiden_system_proposals", json!({ "action": "check_app_update" }));
    let (waiting, error) = approve(&mut s, &card);
    assert_eq!(waiting.status, ProposalStatus::Pending, "the person can answer it again");
    assert_eq!(error.as_deref(), Some("Update installation was cancelled."));
    assert!(!s.settings_ui.update_watch.restarting && !s.post_exit_update.is_armed());

    package.accepted.store(true, Ordering::SeqCst);
    let (applied, error) = approve(&mut s, &card);
    assert_eq!((applied.status, error), (ProposalStatus::Approved, None));
    assert_eq!(package.asked.load(Ordering::SeqCst), 2);
    assert!(s.post_exit_update.is_armed(), "Aiden starts again once it has quit");
    let quits = |s: &App| {
        std::iter::from_fn(|| s.services.events.recv_timeout(Duration::from_secs(20)).ok())
            .any(|event| matches!(event, UiEvent::App(AppEvent::UpdaterQuitForUpdate)))
    };
    assert!(quits(&s), "and quits by itself");
}

/// A Bot's access asks its connectors what they can do, so the window is not needed until it exists.
#[test]
fn a_card_makes_its_bot_without_the_window() {
    let provider = aiden_fake_provider::FakeProvider::start().unwrap();
    let (s, _temp) = crate::turns::tests::test_app_prepared(&provider, |_| {});
    let host = Arc::clone(&s.app_proposals_service().host);
    let change = || commit::Approved {
        kind: ProposalKind::BotCreate,
        payload: json!({
            "name": "Researcher", "instructions": "Look things up.",
            "avatar": { "version": 1, "shape": "wisp", "color": "lilac" },
        }),
        secrets: Secrets::default(),
        remote: false,
    };
    let make = |current: bool| {
        let (host, change) = (Arc::clone(&host), change());
        let asked: aiden_app_proposals::IsCurrent = Arc::new(move || current);
        std::thread::spawn(move || commit::apply_here(&host, &change, &asked).expect("the card makes it"))
            .join()
            .expect("the card's work")
    };
    let bots = || s.services.bots.runtime.app_service.list().map(|bots| bots.len()).unwrap();
    let before = bots();
    make(false).expect_err("whoever approved it is gone");
    assert_eq!(bots(), before);
    make(true).expect("the Bot");
    assert_eq!(bots(), before + 1);
}
