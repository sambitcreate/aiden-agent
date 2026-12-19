//! port-of: main/services/workspace-application-service.test.ts
//!
//! The cases that combine the service with the design canvas, artifacts, background jobs and app
//! controls are in `apps/aiden-desktop/tests/parity/workspace_application_service.rs`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::MacGrantClass;
use aiden_approvals::approval_rules::{
    ApprovalRuleOwner, empty_approval_rules_document, parse_approval_rule_add_input,
};
use aiden_approvals::rules::{
    MemoryRulesStore, RuleMatch, ToolApprovalRuleBook, ToolApprovalRuleTarget, WorkspaceApprovalIdentity,
    empty_tool_approval_rules_document, tool_approval_rule_target,
};
use aiden_approvals::rules_page::{ApprovalRuleBook, MemoryApprovalRuleStore};
use aiden_json::{Object, Value, json};
use aiden_remote_host::workspace_service::{FolderCreationOptions, FolderIdentity, MutationOptions, WorkspaceService};
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;

use crate::workspace_service_support::{FakeHost, Setup, Step, id_of, text, workspace};

const ID: &str = "workspace-1";

fn none() -> MutationOptions<'static> {
    MutationOptions::default()
}

fn fixture() -> (WorkspaceService, FakeHost) {
    Setup::new([workspace(json!({}))]).start()
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T, String>, words: &str) {
    let error = result.unwrap_err();
    assert!(error.contains(words), "{error}");
}

/// ts: shared workspace creation preserves defaults and rejects path authority
#[test]
fn shared_workspace_creation_preserves_defaults_and_rejects_path_authority() {
    let (service, _) = Setup::new([]).start();
    let created = service.create(&json!({ "name": "  Project  ", "permission": "invalid" })).unwrap();
    assert_eq!(
        Value::Object(created),
        json!({ "id": "workspace-new", "name": "Project", "permission": "ask", "createdAt": 123, "updatedAt": 123 })
    );
    refused(service.create(&json!({ "folderPath": "/private/escape" })), "folder picker");
}

/// ts: shared workspace permission updates preserve cancellation and schedule restoration gates
#[test]
fn shared_workspace_permission_updates_preserve_cancellation_and_schedule_restoration_gates() {
    let (service, host) = Setup::new([workspace(json!({ "permission": "full" }))]).start();
    let patch = json!({ "name": " Renamed ", "permission": "none", "memoryEnabled": false });
    let updated = service.update(ID, &patch, none()).unwrap();
    assert_eq!(text(&updated, "name").as_deref(), Some("Renamed"));
    assert_eq!(text(&updated, "permission").as_deref(), Some("none"));
    assert_eq!(updated.get("memoryEnabled"), Some(&Value::Bool(false)));
    assert_eq!(host.events(), ["close-terminal", "close-browser", "cancel-generations", "cancel-schedules", "save"]);

    // The change ended with the first update.
    service.update(ID, &json!({ "name": "Again" }), none()).unwrap();
    assert_eq!(text(host.state().saved.last().unwrap(), "name").as_deref(), Some("Again"));
}

/// ts: switching skills and connectors off for a workspace applies from the next message
#[test]
fn switching_skills_and_connectors_off_for_a_workspace_applies_from_the_next_message() {
    let (service, host) = fixture();
    let patch = json!({
        "disabledSkills": ["Review", " review ", 42, ""],
        "disabledMcpServerIds": ["notion", "notion"],
    });
    let updated = service.update(ID, &patch, none()).unwrap();
    assert_eq!(updated.get("disabledSkills"), Some(&json!(["review"])));
    assert_eq!(updated.get("disabledMcpServerIds"), Some(&json!(["notion"])));
    // A running reply keeps its tools: nothing is cancelled or paused.
    assert_eq!(host.events(), ["save"]);

    let renamed = service.update(ID, &json!({ "name": "Renamed" }), none()).unwrap();
    assert_eq!(renamed.get("disabledSkills"), Some(&json!(["review"])), "an unrelated edit keeps the off-lists");

    let patch = json!({ "disabledSkills": [], "disabledMcpServerIds": "not a list" });
    let cleared = service.update(ID, &patch, none()).unwrap();
    assert!(cleared.get("disabledSkills").is_none());
    assert!(cleared.get("disabledMcpServerIds").is_none());
}

/// ts: shared workspace mutations assert the current revision inside their mutation lease
#[test]
fn shared_workspace_mutations_assert_the_current_revision_inside_their_mutation_lease() {
    let (service, host) = fixture();
    let changed = |_: &Object| Err("revision changed".to_owned());
    let options = MutationOptions { assert_current: Some(&changed), before_save: None };
    refused(service.update(ID, &json!({ "name": "Must not save" }), options), "revision changed");
    assert!(host.events().is_empty());
    refused(service.remove(ID, options), "revision changed");
    assert!(host.events().is_empty());
}

/// ts: shared workspace removal never unregisters a managed worktree
#[test]
fn shared_workspace_removal_never_unregisters_a_managed_worktree() {
    let (service, host) = Setup::new([workspace(json!({
        "folderPath": "/repo/worktree",
        "managedWorktree": {
            "repositoryPath": "/repo", "worktreePath": "/repo/worktree", "branch": "feature", "createdFromHead": "abc123",
        },
    }))])
    .start();
    refused(service.remove(ID, none()), "Delete worktree");
    assert_eq!(host.events(), ["close-terminal", "close-browser"]);
    // The change ended even though the removal was refused.
    refused(service.remove(ID, none()), "Delete worktree");
}

/// ts: shared workspace removal cancels and restores schedules only after passing the managed-worktree guard
#[test]
fn shared_workspace_removal_cancels_and_restores_schedules_only_after_passing_the_managed_worktree_guard() {
    struct Exit(Arc<Mutex<Vec<&'static str>>>);
    impl Drop for Exit {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("exit");
        }
    }
    let tracked = Arc::new(Mutex::new(Vec::new()));
    let mut setup = Setup::new([workspace(json!({ "permission": "ask" }))]).hook(|step| match step {
        Step::RemoveRecord => Err("disk error".to_owned()),
        _ => Ok(()),
    });
    let entered = Arc::clone(&tracked);
    setup.track = Box::new(move || {
        entered.lock().unwrap().push("enter");
        Box::new(Exit(Arc::clone(&entered)))
    });
    let (service, host) = setup.start();
    refused(service.remove(ID, none()), "disk error");
    assert_eq!(
        host.events(),
        [
            "close-terminal",
            "close-browser",
            "cancel-generations",
            "cancel-schedules",
            "remove-record-fail",
            "resume-schedules",
        ]
    );
    assert_eq!(*tracked.lock().unwrap(), ["enter", "exit"]);
}

/// ts: scratch creation marks the workspace as scratch, and folder or named workspaces are not
#[test]
fn scratch_creation_marks_the_workspace_as_scratch_and_folder_or_named_workspaces_are_not() {
    let (service, host) = Setup::new([]).start();
    let scratch = service.create_scratch().unwrap();
    assert_eq!(scratch.get("scratch"), Some(&Value::Bool(true)));
    assert_eq!(host.state().saved[0].get("scratch"), Some(&Value::Bool(true)), "the mark is persisted");
    assert!(service.create(&json!({ "name": "Named" })).unwrap().get("scratch").is_none());
}

/// ts: shared scratch creation removes an empty directory when persistence fails
#[test]
fn shared_scratch_creation_removes_an_empty_directory_when_persistence_fails() {
    let mut setup = Setup::new([]);
    setup.save_error = Some("persistence failed");
    let (service, host) = setup.start();
    refused(service.create_scratch(), "persistence failed");
    assert_eq!(host.events(), ["save", "remove-empty-directory"]);
}

/// ts: shared folder creation serializes duplicate registration and accepts a reviewed display name
#[test]
fn shared_folder_creation_serializes_duplicate_registration_and_accepts_a_reviewed_display_name() {
    let (service, host) = Setup::new([]).start();
    let outcomes = std::thread::scope(|scope| {
        let add = |name: &'static str| {
            let service = &service;
            scope.spawn(move || {
                service.create_from_folder("/approved/project", Some(name), FolderCreationOptions::default())
            })
        };
        let added = [add("Remote Project"), add("Duplicate")];
        added.map(|outcome| outcome.join().unwrap())
    });
    let (saved, refusals): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(Result::is_ok);
    assert_eq!((saved.len(), refusals.len()), (1, 1));
    let name = text(saved[0].as_ref().unwrap(), "name").unwrap();
    assert!(["Remote Project", "Duplicate"].contains(&name.as_str()), "{name}");
    assert!(refusals[0].as_ref().unwrap_err().contains("already registered"));
    assert_eq!(host.state().saved.len(), 1);
}

/// ts: shared folder creation revalidates selected identity before persistence
#[test]
fn shared_folder_creation_revalidates_selected_identity_before_persistence() {
    let (service, host) = Setup::new([]).start();
    let changed = |identity: &FolderIdentity| {
        assert_eq!(identity.canonical_path, "/approved/project");
        Err("selected folder changed".to_owned())
    };
    let options = FolderCreationOptions { from_path: false, assert_current: Some(&changed) };
    refused(service.create_from_folder("/approved/project", Some("Project"), options), "selected folder changed");
    assert!(host.state().saved.is_empty());
}

/// ts: workspace authority revoked during cancellation is checked inside persistence and never saves
#[test]
fn workspace_authority_revoked_during_cancellation_is_checked_inside_persistence_and_never_saves() {
    let current = Arc::new(AtomicBool::new(true));
    let revoke = Arc::clone(&current);
    let (service, host) = Setup::new([workspace(json!({}))])
        .hook(move |step| {
            if *step == Step::CancelGenerations {
                revoke.store(false, Ordering::SeqCst);
            }
            Ok(())
        })
        .start();
    let check = || if current.load(Ordering::SeqCst) { Ok(()) } else { Err("revoked".to_owned()) };
    let assert_current = |_: &Object| check();
    let before_save = |_: Option<&Object>| check();
    for options in [
        MutationOptions { assert_current: Some(&assert_current), before_save: Some(&before_save) },
        // Without the earlier check, the store's own guard still refuses.
        MutationOptions { assert_current: None, before_save: Some(&before_save) },
    ] {
        current.store(true, Ordering::SeqCst);
        refused(service.update(ID, &json!({ "memoryEnabled": false }), options), "revoked");
        assert!(host.state().saved.is_empty());
        assert!(!host.events().contains(&"save".to_owned()));
    }
}

/// ts: removing a workspace forgets its own approval rules, and a failure there does not undo the removal
#[test]
fn removing_a_workspace_forgets_its_own_approval_rules_and_a_failure_there_does_not_undo_the_removal() {
    let book = Arc::new(ApprovalRuleBook::new(Arc::new(MemoryApprovalRuleStore::new(empty_approval_rules_document()))));
    for id in [ID, "workspace-2"] {
        let rule = json!({
            "target": { "kind": "tool", "tool": "web_fetch" },
            "decision": "block",
            "owner": { "kind": "workspace", "workspaceId": id },
        });
        book.add(&parse_approval_rule_add_input(&rule).unwrap()).unwrap();
    }
    let forgets = Arc::clone(&book);
    let (service, _) = Setup::new([workspace(json!({}))])
        .hook(move |step| match step {
            Step::ForgetApprovalRules(id) => forgets
                .forget_owner(&ApprovalRuleOwner::Workspace { workspace_id: id.clone() })
                .map(drop)
                .map_err(|error| error.message()),
            _ => Ok(()),
        })
        .start();
    service.remove(ID, none()).unwrap();
    let owners: Vec<_> = book.list().unwrap().into_iter().map(|rule| rule.owner).collect();
    assert_eq!(owners, [ApprovalRuleOwner::Workspace { workspace_id: "workspace-2".to_owned() }]);

    let (service, host) = Setup::new([workspace(json!({}))])
        .hook(|step| match step {
            Step::ForgetApprovalRules(_) => Err("unreadable".to_owned()),
            _ => Ok(()),
        })
        .start();
    service.remove(ID, none()).unwrap();
    assert!(host.events().contains(&"remove-record".to_owned()));
}

fn no_workspace_fixture(existing: Vec<Object>) -> (WorkspaceService, FakeHost, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let mut setup = Setup::new(existing);
    setup.hidden_root = Some(root.path().to_owned());
    let (service, host) = setup.start();
    (service, host, root)
}

fn is_hidden(workspace: Option<&Object>) -> bool {
    workspace.and_then(|workspace| workspace.get("noWorkspace")) == Some(&Value::Bool(true))
}

fn folder_of(workspace: &Object) -> String {
    text(workspace, "folderPath").unwrap()
}

fn hidden_home(id: &str) -> Object {
    workspace(json!({ "id": id, "name": "No workspace", "folderPath": "/data/chat-folders/home", "noWorkspace": true }))
}

/// ts: each No workspace chat gets its own hidden folder in Aiden's app data
#[test]
fn each_no_workspace_chat_gets_its_own_hidden_folder_in_aidens_app_data() {
    let (service, host, root) = no_workspace_fixture(vec![]);
    let first = service.create_no_workspace().unwrap();
    let second = service.create_no_workspace().unwrap();
    assert!(is_hidden(Some(&first)));
    assert_eq!(text(&first, "name").as_deref(), Some("No workspace"));
    assert_ne!(folder_of(&first), folder_of(&second));
    for created in [&first, &second] {
        let folder = folder_of(created);
        assert_eq!(Path::new(&folder).parent(), Some(root.path().join("chat-folders").as_path()));
        assert!(Path::new(&folder).is_dir());
    }
    assert_eq!(host.state().registry.len(), 2);
}

/// ts: startup gives the folderless default workspace a hidden folder and keeps its chats
#[test]
fn startup_gives_the_folderless_default_workspace_a_hidden_folder_and_keeps_its_chats() {
    let (service, host, _root) = no_workspace_fixture(vec![
        workspace(json!({ "id": "default", "name": "Workspace", "permission": "full" })),
        workspace(json!({ "id": "project", "folderPath": "/code/project" })),
    ]);
    host.state().chat_owners.insert("default".to_owned());
    service.prepare_no_workspace_chats().unwrap();
    let home = host.get("default").unwrap();
    assert!(is_hidden(Some(&home)));
    assert_eq!(text(&home, "permission").as_deref(), Some("full"), "the user's access level is kept");
    assert!(Path::new(&folder_of(&home)).is_dir());
    assert!(!is_hidden(host.get("project").as_ref()));

    // A second start leaves it alone.
    service.prepare_no_workspace_chats().unwrap();
    assert_eq!(folder_of(&host.get("default").unwrap()), folder_of(&home));
}

/// ts: startup releases hidden folders whose draft was never sent, but never the default home
#[test]
fn startup_releases_hidden_folders_whose_draft_was_never_sent_but_never_the_default_home() {
    let (service, host, _root) = no_workspace_fixture(vec![hidden_home("default")]);
    let abandoned = service.create_no_workspace().unwrap();
    let used = service.create_no_workspace().unwrap();
    host.state().chat_owners.insert(id_of(&used));
    service.prepare_no_workspace_chats().unwrap();
    assert!(host.get(&id_of(&abandoned)).is_none());
    assert!(!Path::new(&folder_of(&abandoned)).exists());
    assert!(host.state().trashed.is_empty(), "an empty folder is simply removed");
    assert!(host.get(&id_of(&used)).is_some());
    assert!(host.get("default").is_some());
}

/// ts: deleting the last chat of a No workspace folder moves the folder's files to the Trash
#[test]
fn deleting_the_last_chat_of_a_no_workspace_folder_moves_the_folders_files_to_the_trash() {
    let (service, host, _root) =
        no_workspace_fixture(vec![workspace(json!({ "id": "project", "folderPath": "/code/project" }))]);
    let hidden = service.create_no_workspace().unwrap();
    let id = id_of(&hidden);
    host.state().chat_owners.insert(id.clone());
    std::fs::write(Path::new(&folder_of(&hidden)).join("notes.md"), "kept until deleted").unwrap();

    service.release_no_workspace_after_chat(&id).unwrap();
    assert!(host.get(&id).is_some(), "a folder still used by a chat stays");

    host.state().chat_owners.remove(&id);
    service.release_no_workspace_after_chat(&id).unwrap();
    assert!(host.get(&id).is_none());
    assert_eq!(host.state().trashed, [Path::new(&folder_of(&hidden))]);

    service.release_no_workspace_after_chat("project").unwrap();
    assert!(host.get("project").is_some(), "a real workspace is never released with a chat");
}

/// ts: a paired device's chat in a No workspace folder that holds another chat gets a folder of its own
#[test]
fn a_paired_devices_chat_in_a_no_workspace_folder_that_holds_another_chat_gets_a_folder_of_its_own() {
    let (service, host, _root) = no_workspace_fixture(vec![
        hidden_home("default"),
        workspace(json!({ "id": "project", "folderPath": "/code/project" })),
    ]);
    let first = service.reserve_no_workspace_chat("default").unwrap();
    assert_eq!(first.workspace_id, "default", "an unused hidden folder is used");
    drop(first);
    assert_eq!(host.state().registry.len(), 2);

    host.state().chats_in.insert("default".to_owned(), vec!["older".to_owned()]);
    let fresh = service.reserve_no_workspace_chat("default").unwrap().workspace_id.clone();
    assert_ne!(fresh, "default");
    assert!(is_hidden(host.get(&fresh).as_ref()));

    host.state().chats_in.insert("project".to_owned(), vec!["a".to_owned(), "b".to_owned()]);
    let project = service.reserve_no_workspace_chat("project").unwrap();
    assert_eq!(project.workspace_id, "project", "a real workspace is shared");

    // A phone still aims at a hidden home that was released with its last chat.
    let replacement = service.reserve_no_workspace_chat("released-home").unwrap().workspace_id.clone();
    assert_ne!(replacement, "released-home");
    assert!(is_hidden(host.get(&replacement).as_ref()), "a gone home gets a fresh hidden folder");
    assert!(host.get("released-home").is_none());
}

/// ts: a hidden folder made for a chat moving to No workspace is not handed to a phone's new chat before the move lands
#[test]
fn a_hidden_folder_made_for_a_chat_moving_to_no_workspace_is_not_handed_to_a_phones_new_chat_before_the_move_lands() {
    let (service, _host, _root) = no_workspace_fixture(vec![]);
    let (workspace, held) = service.reserve_new_no_workspace().unwrap();
    assert!(is_hidden(Some(&workspace)));
    let id = id_of(&workspace);
    // Empty, so a phone lists it; its new chat still gets a folder of its own.
    let phone = service.reserve_no_workspace_chat(&id).unwrap();
    assert_ne!(phone.workspace_id, id);
    drop(phone);
    drop(held);
    // A move that never landed leaves it free again (and releasable).
    assert_eq!(service.reserve_no_workspace_chat(&id).unwrap().workspace_id, id);
}

/// ts: private workspace assignment excludes concurrent drafts and forks until commit settles
#[test]
fn private_workspace_assignment_excludes_concurrent_drafts_and_forks_until_commit_settles() {
    let mut home = hidden_home("home");
    home.insert("permission", "none".into());
    let (service, host, _root) = no_workspace_fixture(vec![home]);
    let claims = std::thread::scope(|scope| {
        let claim = || scope.spawn(|| service.reserve_no_workspace_chat("home").unwrap());
        let claims = [claim(), claim()];
        claims.map(|claim| claim.join().unwrap())
    });
    let homes = claims.iter().filter(|claim| claim.workspace_id == "home").count();
    assert_eq!(homes, 1, "exactly one of them gets the home");
    let home = host.get("home").unwrap();
    assert_eq!(text(&home, "permission").as_deref(), Some("none"), "chosen draft access stays on its unused home");
    // A newly published private target is not free while its owning copy prepares.
    let other = claims.iter().find(|claim| claim.workspace_id != "home").unwrap();
    let third = service.reserve_no_workspace_chat(&other.workspace_id).unwrap();
    assert_ne!(third.workspace_id, other.workspace_id);
    drop((claims, third));
    let retried = service.reserve_no_workspace_chat("home").unwrap();
    assert_eq!(retried.workspace_id, "home", "a failed uncommitted claim becomes reusable");
}

/// ts: each way of adding a workspace counts once, and a failed save counts nothing
#[test]
fn each_way_of_adding_a_workspace_counts_once_and_a_failed_save_counts_nothing() {
    let (service, host) = Setup::new([]).start();
    service.create(&json!({ "name": "Named" })).unwrap();
    service.create_from_folder("/approved/picked", None, FolderCreationOptions::default()).unwrap();
    let typed = FolderCreationOptions { from_path: true, assert_current: None };
    service.create_from_folder("/approved/typed", None, typed).unwrap();
    service.create_scratch().unwrap();
    let added = |kind: &str| json!({ "event": "workspace_added", "props": { "kind": kind } });
    assert_eq!(host.state().reported, [added("folder"), added("folder"), added("path"), added("scratch")]);

    let mut setup = Setup::new([]);
    setup.save_error = Some("persistence failed");
    let (service, host) = setup.start();
    refused(service.create_scratch(), "persistence failed");
    refused(service.create(&json!({ "name": "Named" })), "persistence failed");
    refused(
        service.create_from_folder("/approved/project", None, FolderCreationOptions::default()),
        "persistence failed",
    );
    assert!(host.state().reported.is_empty());
}

/// ts: a workspace's own approval mode and Mac grants change without stopping its chats, and count by mode only
#[test]
fn a_workspaces_own_approval_mode_and_mac_grants_change_without_stopping_its_chats_and_count_by_mode_only() {
    let (service, host) = fixture();
    let customized = service.update(ID, &json!({ "approvalMode": "never" }), none()).unwrap();
    assert_eq!(text(&customized, "approvalMode").as_deref(), Some("never"));
    assert_eq!(text(&customized, "permission").as_deref(), Some("ask"));
    // The gate reads the mode per call, so a running reply is not cancelled.
    assert_eq!(host.events(), ["save"]);

    // Saving the same mode again counts nothing; going back to the global mode does.
    service.update(ID, &json!({ "approvalMode": "never", "name": "Same" }), none()).unwrap();
    let following = service.update(ID, &json!({ "approvalMode": null }), none()).unwrap();
    assert!(following.get("approvalMode").is_none());
    let changed =
        |mode: &str| json!({ "event": "approval_mode_changed", "props": { "mode": mode, "scope": "workspace" } });
    assert_eq!(host.state().reported, [changed("never"), changed("global")]);

    refused(service.update(ID, &json!({ "approvalMode": "full" }), none()), "approval mode");
    refused(service.update(ID, &json!({ "revokeMacGrant": "everything" }), none()), "Mac permission");
}

/// ts: changing a Full workspace keeps its shell and file grants and stores Ask for an older release
#[test]
fn changing_a_full_workspace_keeps_its_shell_and_file_grants_and_stores_ask_for_an_older_release() {
    let (service, host) = Setup::new([workspace(json!({ "permission": "full" }))]).start();
    let updated = service.update(ID, &json!({ "revokeMacGrant": "files" }), none()).unwrap();
    assert_eq!(text(&updated, "permission").as_deref(), Some("ask"), "an older release reads Ask, never wider");
    assert_eq!(text(&updated, "approvalMode").as_deref(), Some("never"), "this release keeps the reach it had");
    assert_eq!(updated.get("macGrants"), Some(&json!({ "shell": true })));
    // The stored access changed, so running chats stop as for any access change.
    assert!(host.events().contains(&"cancel-generations".to_owned()));

    let cleared = service.update(ID, &json!({ "revokeMacGrant": "shell" }), none()).unwrap();
    assert!(cleared.get("macGrants").is_none());

    // An older client choosing Full gets the legacy reading back, with no own mode left over.
    let full = service.update(ID, &json!({ "permission": "full" }), none()).unwrap();
    assert_eq!(text(&full, "permission").as_deref(), Some("full"));
    assert!(full.get("approvalMode").is_none());
}

/// ts: Allow in this workspace saves the grant through the application, without stopping the chat that asked
#[test]
fn allow_in_this_workspace_saves_the_grant_through_the_application_without_stopping_the_chat_that_asked() {
    let (service, host) = fixture();
    let saved = service.grant_mac(ID, MacGrantClass::Shell).unwrap().unwrap();
    assert_eq!(saved.get("macGrants"), Some(&json!({ "shell": true })));
    assert_eq!(host.state().changed, 1, "the sidebar and Workspace settings refresh");
    assert_eq!(host.events(), ["save"], "nothing is cancelled: the card's own call is about to run");
    assert_eq!(service.grant_mac("missing", MacGrantClass::Shell), Ok(None));
}

/// ts: a grant and a settings change that cross never lose the grant
#[test]
fn a_grant_and_a_settings_change_that_cross_never_lose_the_grant() {
    let bump = |workspace: &mut Object| {
        let updated = workspace.get("updatedAt").and_then(Value::as_f64).unwrap();
        workspace.insert("updatedAt", (updated + 1.0).into());
    };
    let mut setup = Setup::new([workspace(json!({}))]);
    setup.bumps_updated_at = true;
    let (service, host) = setup.start();

    // Another save lands between this read and the write that follows it.
    host.state().after_read.push_back(Box::new(move |current| {
        current.insert("name", "Renamed elsewhere".into());
        bump(current);
    }));
    service.grant_mac(ID, MacGrantClass::Files).unwrap();
    let current = host.get(ID).unwrap();
    assert_eq!(text(&current, "name").as_deref(), Some("Renamed elsewhere"));
    assert_eq!(current.get("macGrants"), Some(&json!({ "files": true })));

    // A settings update that read the workspace before a grant landed does not drop the grant.
    host.state().after_read.push_back(Box::new(move |current| {
        current.insert("macGrants", json!({ "files": true, "shell": true }));
        bump(current);
    }));
    refused(service.update(ID, &json!({ "name": "Mine" }), none()), "changed");
    assert_eq!(host.get(ID).unwrap().get("macGrants"), Some(&json!({ "files": true, "shell": true })));
}

fn on_old_folder(workspace: &Object) -> bool {
    text(workspace, "folderPath").as_deref() == Some("/Users/me/old")
}

/// ts: a workspace whose folder went missing can point at another folder and keeps its id and settings
#[test]
fn a_workspace_whose_folder_went_missing_can_point_at_another_folder_and_keeps_its_id_and_settings() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&steps);
    let existing = json!({ "folderPath": "/Users/me/old", "permission": "full", "memoryEnabled": false });
    let mut setup = Setup::new([workspace(existing)]).hook(move |step| {
        if !matches!(step, Step::CancelGenerations | Step::BeginMemoryMove) {
            record.lock().unwrap().push(step.clone());
        }
        Ok(())
    });
    setup.folder_missing = Box::new(on_old_folder);
    setup.realpath = |path| path.replace("/link/", "/Users/me/");
    setup.moves_memory = true;
    let (service, host) = setup.start();

    let saved = service.change_missing_folder(ID, "/link/new", none()).unwrap();

    // The canonical folder is saved; access and memory choices stay as they were.
    assert_eq!(id_of(&saved), ID);
    assert_eq!(folder_of(&saved), "/Users/me/new");
    assert_eq!(text(&saved, "permission").as_deref(), Some("full"));
    assert_eq!(saved.get("memoryEnabled"), Some(&Value::Bool(false)));
    // Everything still aimed at the old folder stops before the record changes. The memory keyed
    // by the folder is promised to the new one before the save and moved once it lands.
    assert_eq!(
        host.events(),
        [
            "close-terminal",
            "close-browser",
            "cancel-generations",
            "memory-intent workspace-1 /Users/me/old -> /Users/me/new",
            "save",
            "memory-finish saved=true",
        ]
    );
    // The design canvas stays: only the apps of the old folder are forgotten.
    assert_eq!(
        *steps.lock().unwrap(),
        [
            Step::RevokeDesignGrants("/Users/me/old".to_owned()),
            Step::ForgetDesignApps(ID.to_owned(), "/Users/me/old".to_owned()),
            Step::ForgetToolApprovals(ID.to_owned()),
            Step::AfterFolderChanged {
                id: ID.to_owned(),
                folder: "/Users/me/new".to_owned(),
                previous: "/Users/me/old".to_owned(),
            },
        ]
    );

    // Now present, so a second change is refused.
    refused(service.change_missing_folder(ID, "/Users/me/other", none()), "still there");
}

/// ts: changing a missing folder clears remembered workspace tool approval rules while preserving peers and Bot rules
#[test]
fn changing_a_missing_folder_clears_remembered_workspace_tool_approval_rules_while_preserving_peers_and_bot_rules() {
    let book = Arc::new(ToolApprovalRuleBook::new(
        Arc::new(MemoryRulesStore::new(empty_tool_approval_rules_document())),
        None,
        None,
        Some(Arc::new(|_: &str| true)),
    ));
    let identity = |path: &str, inode: &str, birthtime: &str| WorkspaceApprovalIdentity {
        lexical: path.into(),
        canonical: path.into(),
        device: "1".into(),
        inode: inode.into(),
        birthtime: birthtime.into(),
    };
    let old = identity("/Users/me/old", "10", "100");
    let other = identity("/Users/me/other", "20", "200");
    let target = |tool: &str, args: Value, workspace_id: &str, identity: &WorkspaceApprovalIdentity| {
        tool_approval_rule_target(tool, &args, Some(workspace_id), Some(identity)).unwrap()
    };
    let own: ToolApprovalRuleTarget = target("run_command", json!({ "command": "npm test" }), ID, &old);
    let own_chat = target("edit_file", json!({ "path": "src/app.ts" }), ID, &old);
    let peer = target("run_command", json!({ "command": "npm test" }), "workspace-2", &other);
    book.grant(RuleMatch::Always, "chat-1", &own, Some("Old")).unwrap();
    book.grant(RuleMatch::Chat, "chat-1", &own_chat, None).unwrap();
    book.grant(RuleMatch::Always, "chat-2", &peer, Some("Other")).unwrap();
    let connection = BotApprovalRuleTarget::Connection { server_id: "gcal".into(), tool: "create_event".into() };
    book.grant_bot("bot:ada", &connection, "Calendar", "op-1", None).unwrap();

    let forgets = Arc::clone(&book);
    let mut setup = Setup::new([workspace(json!({ "folderPath": "/Users/me/old" }))]).hook(move |step| match step {
        Step::ForgetToolApprovals(id) => forgets.forget_workspace(id).map(drop).map_err(|error| error.to_string()),
        _ => Ok(()),
    });
    setup.folder_missing = Box::new(on_old_folder);
    let (service, _) = setup.start();
    service.change_missing_folder(ID, "/Users/me/new", none()).unwrap();

    assert_eq!(book.match_rule("chat-1", &own).unwrap(), None);
    assert_eq!(book.match_rule("chat-1", &own_chat).unwrap(), None);
    let left: Vec<_> = book.list().unwrap().into_iter().map(|rule| rule.workspace_id).collect();
    assert_eq!(left, ["workspace-2"]);
    assert_eq!(book.match_rule("chat-2", &peer).unwrap(), Some(RuleMatch::Always));
    assert_eq!(book.list_bot(None).unwrap().len(), 1);
}

/// ts: a folder change whose memory move cannot be recorded leaves the workspace on its old folder
#[test]
fn a_folder_change_whose_memory_move_cannot_be_recorded_leaves_the_workspace_on_its_old_folder() {
    let mut setup = Setup::new([workspace(json!({ "folderPath": "/Users/me/old" }))]).hook(|step| match step {
        Step::BeginMemoryMove => Err("disk full".to_owned()),
        _ => Ok(()),
    });
    setup.folder_missing = Box::new(|_| true);
    let (service, host) = setup.start();
    refused(service.change_missing_folder(ID, "/Users/me/new", none()), "disk full");
    assert!(host.state().saved.is_empty());
}

/// ts: changing a missing folder refuses Aiden's own folders, a folder in use and a file
#[test]
fn changing_a_missing_folder_refuses_aidens_own_folders_a_folder_in_use_and_a_file() {
    let missing_everywhere = |existing: Vec<Object>, is_directory: bool| {
        let mut setup = Setup::new(existing).hook(|step| match step {
            Step::BeginMemoryMove => Err("a refused change must not touch memory".to_owned()),
            _ => Ok(()),
        });
        setup.folder_missing = Box::new(|_| true);
        setup.is_directory = is_directory;
        setup.start()
    };
    // Each refusal leaves the workspace's terminals, browser and replies running.
    let untouched = |host: &FakeHost| host.state().saved.is_empty() && host.events().is_empty();

    for managed in [
        json!({ "folderPath": "/hidden/chat", "noWorkspace": true }),
        json!({
            "folderPath": "/repo-worktrees/feature",
            "managedWorktree": { "worktreePath": "/repo-worktrees/feature" },
        }),
    ] {
        let (service, host) = missing_everywhere(vec![workspace(managed)], true);
        refused(service.change_missing_folder(ID, "/Users/me/new", none()), "Aiden manages");
        assert!(untouched(&host));
    }

    let old = workspace(json!({ "folderPath": "/Users/me/old" }));
    let taken = workspace(json!({ "id": "workspace-2", "folderPath": "/Users/me/other" }));
    let (service, host) = missing_everywhere(vec![old.clone(), taken], true);
    refused(service.change_missing_folder(ID, "/Users/me/other", none()), "already registered");
    assert!(untouched(&host));

    let (service, host) = missing_everywhere(vec![old], false);
    refused(service.change_missing_folder(ID, "/Users/me/notes.txt", none()), "Choose a folder");
    assert!(untouched(&host));
}
