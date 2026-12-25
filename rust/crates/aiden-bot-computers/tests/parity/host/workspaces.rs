//! port-of: main/services/bot-computers/host.test.ts
//! Each Bot's folder on its computer: who can open it, how it is changed, and when it goes.

use super::*;

const SHARED: &str = BOT_COMPUTER_SHARED_ID;

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// main: Linux Bot computers disable Lume VNC, … (its folder checks)
#[tokio::test]
async fn the_guest_can_write_in_the_computer_folder_and_only_the_person_can_open_what_holds_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let bots = context.dir().join("bots").join("ada");
        for parent in [&bots, &context.root().join("base-shared")] {
            assert_eq!(mode(parent), 0o700, "{}", parent.display());
            assert_eq!(mode(&parent.join("Computer")), 0o777, "{}", parent.display());
        }
    })
    .await;
}

/// main: sharedDirForVm refuses symbolic links planted inside the host Computer workspace
#[tokio::test]
async fn a_link_where_a_folder_belongs_is_refused_and_nothing_is_made_behind_it() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let outside = tempfile::tempdir().unwrap();
        let shared = context.root().join("computers").join(SHARED).join("Computer");
        std::fs::create_dir_all(&shared).unwrap();
        std::os::unix::fs::symlink(outside.path(), shared.join("bots")).unwrap();
        assert_code(context.host.give("ada").await, BotComputerErrorCode::Invalid);
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    })
    .await;
}

/// main: while a shared VM is running, deleteForBot and assignComputer never touch host Computer/bots symlinks and run over guest SSH
#[tokio::test]
async fn while_a_computer_is_on_its_folders_are_changed_inside_the_guest_and_never_through_a_link() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();

        // A Bot swaps the folder it can write in for a link to this Mac's own files.
        let outside = tempfile::tempdir().unwrap();
        let folder = |bot_id: &str| outside.path().join(bot_computer_workspace_dir_name(bot_id).unwrap());
        std::fs::create_dir(folder("ada")).unwrap();
        std::fs::write(folder("ada").join("keep-me.txt"), "host-secret").unwrap();
        let bots = context.workspace(SHARED, "ada").parent().unwrap().to_owned();
        std::fs::remove_dir_all(&bots).unwrap();
        std::os::unix::fs::symlink(outside.path(), &bots).unwrap();
        let in_guest = |bot_id: &str, command: &str| {
            let path = format!("/mnt/aiden-shared/Computer/bots/{}", bot_computer_workspace_dir_name(bot_id).unwrap());
            context.ssh_calls().iter().any(|call| call.script().contains(&path) && call.script().contains(command))
        };

        let asked = context.ssh_calls().len();
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(folder("ada").join("keep-me.txt").exists(), "this Mac's file is still there");
        assert!(in_guest("ada", "rm -rf"));

        context.host.assign_computer("cyd", BotComputerAssignTarget::Shared).await.unwrap();
        assert!(!folder("cyd").exists(), "nothing is made behind the link");
        assert!(in_guest("cyd", "mkdir -p"));
        // Every such change first checks the folder isn't a link in the guest either.
        for call in context.ssh_calls().split_off(asked).iter().filter(|call| call.script().contains("/bots/")) {
            assert!(call.script().contains("! -L"), "{}", call.script());
        }
    })
    .await;
}

/// main: reassigning the last Bot off a VM releases orphaned person Take over, and deletes clean workspace folders
#[tokio::test]
async fn moving_the_last_bot_away_ends_a_take_over_and_deleting_a_computer_deletes_its_folder() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(!context.workspace(SHARED, "ada").exists());
        assert!(context.workspace(SHARED, "ben").is_dir());

        let control = context.host.control();
        control.take_over("ben", BotComputerTakeOverSource::Viewer);
        assert_eq!(control.controller_for_scope(SHARED), BotComputerController::Person);
        let own = context.host.assign_computer("ben", new_computer("Ben Solo")).await.unwrap().computer_id;
        assert_eq!(control.controller_for_scope(SHARED), BotComputerController::Bot, "nobody is left to give it back");

        let computers = context.root().join("computers");
        delete_vm(&context.host, SHARED, false).await.unwrap();
        assert!(!computers.join(SHARED).exists());
        assert!(computers.join(&own).is_dir());
        context.host.delete_for_bot("ben").await.unwrap();
        assert!(!computers.join(&own).exists(), "a Bot's own computer goes with the Bot");
    })
    .await;
}

/// main: deleteForBot while a shared VM is stopping waits for the stop and removes the Bot's workspace subfolder on disk
#[tokio::test]
async fn deleting_a_bot_while_its_computer_is_stopping_deletes_its_folder_once_it_is_off() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        context.config().stop_delay_ms = 200;
        let stops = call_op(&context.calls(), "stop").len();
        let host = context.host.clone();
        let stopping = tokio::spawn(async move { host.stop("ben", BotComputerStopReason::Person).await });
        wait_until("the stop to reach Lume", || call_op(&context.calls(), "stop").len() > stops).await;
        let asked = context.ssh_calls().len();
        context.host.delete_for_bot("ada").await.unwrap();
        stopping.await.unwrap().unwrap();
        assert!(!context.workspace(SHARED, "ada").exists());
        assert!(context.workspace(SHARED, "ben").is_dir());
        let removed = context.ssh_calls().split_off(asked).iter().any(|call| call.script().contains("rm -rf"));
        assert!(!removed, "a computer going away is asked for nothing");
        context.config().stop_delay_ms = 0;
    })
    .await;
}

/// main: switching a Bot's computer keeps its files on the old computer; only Remove deletes its folder
#[tokio::test]
async fn switching_computers_keeps_a_bots_files_and_only_remove_deletes_them() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let host = &context.host;
        host.give("ada").await.unwrap();
        host.give("ben").await.unwrap();
        let report = context.workspace(SHARED, "ada").join("report.md");
        std::fs::write(&report, "Days of work").unwrap();
        let kept = || std::fs::read_to_string(&report).is_ok_and(|text| text == "Days of work");

        let own = host.assign_computer("ada", new_computer("Ada Solo")).await.unwrap().computer_id;
        assert!(kept());
        assert!(context.workspace(&own, "ada").is_dir());
        host.assign_computer("ada", BotComputerAssignTarget::Shared).await.unwrap();
        assert!(kept(), "going back finds them where she left them");
        assert!(context.workspace(&own, "ada").is_dir(), "and her own computer keeps hers");

        // The same while the computer she leaves is on.
        start(host, "ada").await.unwrap();
        let asked = context.ssh_calls().len();
        host.assign_computer("ada", existing_computer(&own)).await.unwrap();
        let removed = context.ssh_calls().split_off(asked).iter().any(|call| call.script().contains("rm -rf"));
        assert!(!removed);
        assert!(kept());

        host.assign_computer("ada", BotComputerAssignTarget::Shared).await.unwrap();
        host.stop("ben", BotComputerStopReason::Person).await.unwrap();
        host.delete_for_bot("ada").await.unwrap();
        assert!(!context.workspace(SHARED, "ada").exists());
        assert!(context.workspace(SHARED, "ben").is_dir());
    })
    .await;
}
