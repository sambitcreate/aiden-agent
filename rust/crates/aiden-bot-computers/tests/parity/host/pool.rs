//! port-of: main/services/bot-computers/host.test.ts
//! The computers Bots can be put on: one they share by default, and any number of their own.

use super::*;

const SHARED: &str = BOT_COMPUTER_SHARED_ID;

/// main: shared computer is the default: multiple Bots share one VM, keep per-Bot folders beside Shared, and deleting one Bot keeps the shared VM
#[tokio::test]
async fn bots_share_one_computer_by_default_and_pausing_or_deleting_one_leaves_it_to_the_others() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let status = context.host.status().await.unwrap();
        assert_eq!(status.settings.default_computer_mode, BotComputerDefaultMode::Shared);
        assert!(status.vms.is_empty(), "nothing is made before a Bot needs it");

        // Two Bots given a computer at once.
        let (ada, ben) = tokio::join!(context.host.give("ada"), context.host.give("ben"));
        for given in [ada.unwrap(), ben.unwrap()] {
            assert_eq!((given.computer_id.as_str(), given.vm_name.as_str()), (SHARED, BOT_COMPUTER_SHARED_VM));
            assert!(given.shared);
        }
        let clones = call_op(&context.calls(), "clone");
        let of_shared = clones.iter().filter(|call| call.name.as_deref() == Some(BOT_COMPUTER_SHARED_VM)).count();
        assert_eq!(of_shared, 1, "the shared computer is made once");
        assert!(context.workspace(SHARED, "ada").is_dir());
        assert!(context.workspace(SHARED, "ben").is_dir());

        let ada = start(&context.host, "ada").await.unwrap();
        let ben = start(&context.host, "ben").await.unwrap();
        assert_eq!((&ada.vm_name, ada.vnc.port), (&ben.vm_name, ben.vnc.port));
        assert_eq!(ada.vnc.password, ben.vnc.password);
        let status = context.host.status().await.unwrap();
        assert_eq!(status.vms.len(), 1);
        assert_eq!(status.vms[0].kind, BotComputerKind::Shared);
        let assigned: HashSet<&str> = status.vms[0].assigned_bot_ids.iter().map(String::as_str).collect();
        assert_eq!(assigned, HashSet::from(["ada", "ben"]));

        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        assert!(context.vm_running(BOT_COMPUTER_SHARED_VM), "Ben may still be using it");
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Running);

        context.host.delete_for_bot("ada").await.unwrap();
        assert!(context.host.computer("ada").await.is_none());
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Running);
        assert!(context.vm_running(BOT_COMPUTER_SHARED_VM));
        assert_eq!(vm_status(&context.host, SHARED).await.unwrap().assigned_bot_ids, ["ben"]);
    })
    .await;
}

/// main: first-class VM pool supports create, rename, assign existing/new, refuse busy delete, force delete, and resetComputer
#[tokio::test]
async fn computers_are_made_renamed_assigned_reset_and_deleted_on_their_own() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let host = &context.host;
        host.give("ada").await.unwrap();
        let made = host.create_computer(Some("Research Linux")).await.unwrap();
        assert_eq!((made.kind, made.name.as_str()), (BotComputerKind::Dedicated, "Research Linux"));
        assert!(made.assigned_bot_ids.is_empty());
        assert_eq!(host.rename_computer(&made.id, "Lab Linux").await.unwrap().name, "Lab Linux");

        let ada = host.assign_computer("ada", existing_computer(&made.id)).await.unwrap();
        assert_eq!((&ada.computer_id, ada.computer_name.as_str()), (&made.id, "Lab Linux"));
        assert!(!ada.shared);
        assert_code(delete_vm(host, &made.id, false).await, BotComputerErrorCode::Busy);

        let ben = host.assign_computer("ben", new_computer("Ben Box")).await.unwrap();
        assert_eq!(ben.computer_name, "Ben Box");
        assert!(!ben.shared);
        assert!(ben.computer_id != made.id && ben.computer_id != SHARED);

        delete_vm(host, &made.id, true).await.unwrap();
        assert!(host.computer("ada").await.is_none());
        assert!(vm_status(host, &made.id).await.is_none());
        assert!(!context.vm_names().contains(&made.vm_name));

        let clones = call_op(&context.calls(), "clone").len();
        let reset = host.reset_computer(SHARED, false).await.unwrap();
        assert_eq!((reset.id.as_str(), reset.vm_name.as_str()), (SHARED, BOT_COMPUTER_SHARED_VM));
        assert_eq!(call_op(&context.calls(), "clone").len(), clones + 1, "it is a fresh copy of the base");
    })
    .await;
}

/// main: assignComputerWithProvenance guards deleteComputer with creationToken and shared-owner checks
#[tokio::test]
async fn undoing_a_change_deletes_only_the_computer_it_made_and_only_while_nobody_is_on_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let host = &context.host;
        let assigned = host.assign_computer_with_provenance("ada", new_computer("Ada Box")).await.unwrap();
        let made = assigned.created_computer.expect("the change made a computer");
        let undo = |token: &str| {
            let options = DeleteComputerOptions { force: false, creation_token: Some(token.to_owned()) };
            host.delete_computer(&made.computer_id, options)
        };
        host.assign_computer("ada", BotComputerAssignTarget::Shared).await.unwrap();
        assert_code(undo("wrong-token").await, BotComputerErrorCode::Busy);

        // Another Bot was put on it before the change was undone.
        let again = host.assign_computer_with_provenance("ben", existing_computer(&made.computer_id)).await.unwrap();
        assert_eq!(again.created_computer, None, "Ben's change made nothing");
        assert_code(undo(&made.creation_token).await, BotComputerErrorCode::Busy);
        assert_eq!(host.computer("ben").await.unwrap().computer_id, made.computer_id);

        host.assign_computer("ben", BotComputerAssignTarget::Shared).await.unwrap();
        undo(&made.creation_token).await.unwrap();
        assert!(vm_status(host, &made.computer_id).await.is_none());
    })
    .await;
}

/// main: removeEverything racing a shared give and a later deleteComputer settles without deadlocking
#[tokio::test]
async fn give_remove_everything_and_delete_at_once_all_finish() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let host = &context.host;
        let all = async { tokio::join!(host.give("ada"), host.remove_everything(), delete_vm(host, SHARED, true)) };
        let (_, removed, _) = tokio::time::timeout(Duration::from_secs(20), all).await.expect("no deadlock");
        removed.unwrap();
        assert!(host.status().await.unwrap().vms.is_empty());
    })
    .await;
}

/// main: concurrent deleteComputer and assignComputer serialize cleanly without leaving dangling assignments
#[tokio::test]
async fn a_bot_is_never_left_on_a_computer_deleted_at_the_same_moment() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let host = &context.host;
        for delete_first in [true, false] {
            let made = host.create_computer(None).await.unwrap();
            let (delete, assign) =
                (delete_vm(host, &made.id, false), host.assign_computer("ada", existing_computer(&made.id)));
            let (deleted, assigned) = if delete_first {
                tokio::join!(biased; delete, assign)
            } else {
                let (assigned, deleted) = tokio::join!(biased; assign, delete);
                (deleted, assigned)
            };
            let exists = vm_status(host, &made.id).await.is_some();
            let ada = host.computer("ada").await;
            if deleted.is_ok() {
                assert!(!exists);
                assert!(ada.is_none(), "Ada isn't on a computer that is gone");
                assert_code(assigned, BotComputerErrorCode::NoComputer);
            } else {
                assert_code(deleted, BotComputerErrorCode::Busy);
                assert!(exists);
                assert_eq!(ada.unwrap().computer_id, made.id);
                host.delete_for_bot("ada").await.unwrap();
            }
        }
    })
    .await;
}

/// main: concurrent give/assignComputer('shared') and deleteComputer('shared') serialize cleanly inside vm:shared
#[tokio::test]
async fn a_bot_put_on_the_shared_computer_as_it_is_deleted_ends_up_on_one() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let host = &context.host;
        host.give("ada").await.unwrap();
        host.delete_for_bot("ada").await.unwrap();
        for bot_id in ["ben", "cyd"] {
            let put = async {
                match bot_id {
                    "ben" => host.give(bot_id).await,
                    _ => host.assign_computer(bot_id, BotComputerAssignTarget::Shared).await,
                }
            };
            let (given, deleted) = tokio::join!(put, delete_vm(host, SHARED, false));
            assert_eq!(given.unwrap().computer_id, SHARED);
            if deleted.is_err() {
                assert_code(deleted, BotComputerErrorCode::Busy);
            }
            assert_eq!(host.computer(bot_id).await.unwrap().computer_id, SHARED);
            assert_eq!(vm_status(host, SHARED).await.unwrap().assigned_bot_ids, [bot_id]);
            assert!(context.vm_names().iter().any(|name| name == BOT_COMPUTER_SHARED_VM));
            host.delete_for_bot(bot_id).await.unwrap();
        }
    })
    .await;
}

/// main: reconcile skips marking a VM stale while its vm turn is active (e.g. concurrent reset)
#[tokio::test]
async fn the_startup_check_doesnt_call_a_computer_being_reset_broken() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        // The check runs while Reset copies the base, when Lume has no such VM.
        context.config().clone_delay_ms = 300;
        let clones = call_op(&context.calls(), "clone").len();
        let host = context.host.clone();
        let resetting = tokio::spawn(async move { host.reset_computer(SHARED, false).await });
        wait_until("Reset's copy", || call_op(&context.calls(), "clone").len() > clones).await;
        assert!(!context.vm_names().iter().any(|name| name == BOT_COMPUTER_SHARED_VM));
        context.host.reconcile().await.unwrap();
        resetting.await.unwrap().unwrap();
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        context.config().clone_delay_ms = 0;
    })
    .await;
}

/// main: ensureRunning re-reads assignment after waiting on a Bot turn and starts the new VM
#[tokio::test]
async fn a_call_during_a_switch_starts_the_new_computer_and_never_the_old_one() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        // The switch is held while it looks up the name the new computer gets.
        let gate = Arc::new(StartGate::default());
        let held = gate.arm();
        context.on_name(move |_| {
            let gate = Arc::clone(&gate);
            Box::pin(async move { gate.pass().await })
        });
        let host = context.host.clone();
        let switching =
            tokio::spawn(async move { host.assign_computer("ada", BotComputerAssignTarget::New { name: None }).await });
        held.at_gate.await.unwrap();
        let host = context.host.clone();
        let starting = tokio::spawn(async move { start(&host, "ada").await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let ran_old = || context.run_calls_for(BOT_COMPUTER_SHARED_VM).len();
        assert_eq!(ran_old(), 0, "nothing starts halfway through the switch");

        held.release.send(()).unwrap();
        let moved = switching.await.unwrap().unwrap();
        let connection = starting.await.unwrap().unwrap();
        assert_ne!(moved.vm_name, BOT_COMPUTER_SHARED_VM);
        assert_eq!(connection.vm_name, moved.vm_name);
        assert_eq!(ran_old(), 0);
    })
    .await;
}

/// main: assignComputerWithProvenance rejects instead of returning stale status when the target VM is force-deleted mid-switch
#[tokio::test]
async fn a_switch_to_a_computer_deleted_meanwhile_fails() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        let target = context.host.assign_computer("ben", new_computer("Race Target")).await.unwrap().computer_id;
        start(&context.host, "ben").await.unwrap();

        // The switch is held while it makes Ada's folder in the running computer.
        let gate = Arc::new(StartGate::default());
        let held = gate.arm();
        let folder = bot_computer_workspace_dir_name("ada").unwrap();
        context.on_ssh(move |args| {
            let script = args.last().map_or("", String::as_str);
            let making = script.contains("mkdir -p --") && script.contains(&folder);
            let gate = Arc::clone(&gate);
            Box::pin(async move {
                if making {
                    gate.pass().await;
                }
            })
        });
        let (host, to) = (context.host.clone(), existing_computer(&target));
        let switching = tokio::spawn(async move { host.assign_computer_with_provenance("ada", to).await });
        held.at_gate.await.unwrap();
        // The person confirms the delete now; it runs as soon as the switch lets go.
        let (host, id) = (context.host.clone(), target.clone());
        let deleting = tokio::spawn(async move { delete_vm(&host, &id, true).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        held.release.send(()).unwrap();
        assert_code(switching.await.unwrap(), BotComputerErrorCode::NoComputer);
        deleting.await.unwrap().unwrap();
        assert!(context.host.computer("ada").await.is_none());
    })
    .await;
}
