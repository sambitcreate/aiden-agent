//! port-of: main/services/bot-computers/host.test.ts
//! The first launch after an upgrade deletes the macOS computers earlier versions made, once.

use super::*;

const LEGACY_PASSWORD: &str = "OldMacosPassword0123456789abcdef";

/// What an Aiden with macOS computers saved, with a computer for each of `bots`.
pub(super) fn macos_state(bots: &[&str]) -> Value {
    let computer = |(index, bot_id): (usize, &&str)| {
        let vm_name = bot_computer_vm_name(bot_id).unwrap();
        ((*bot_id).to_owned(), json!({ "vmName": vm_name, "baseBuild": "25G83", "createdAt": 100 + index }))
    };
    json!({
        "version": 1,
        "settings": { "maxRunning": 2, "idleStopMinutes": 10 },
        "setup": { "baseBuild": "25G83", "baseVersion": "26.6.2" },
        "computers": bots.iter().enumerate().map(computer).collect::<serde_json::Map<_, _>>(),
    })
}

/// A Debian image with a Linux build's name.
fn linux_image() -> Overrides {
    Overrides { image: Some(pin("20261123-2671", "13", &restore_image())), ..Default::default() }
}

fn notes(context: &Harness) -> Vec<(String, String)> {
    context.shared.notes.written.lock().unwrap().clone()
}

/// main: first-launch macOS cleanup stops and deletes only Aiden's macOS VMs and IPSWs, notifies each Bot once, keeps settings, and auto-clones after Linux setup
#[tokio::test]
async fn the_first_launch_removes_only_aidens_macs_tells_each_bot_once_and_linux_replaces_them() {
    with_host(linux_image(), |context| async move {
        let (ada, bea) = (bot_computer_vm_name("ada").unwrap(), bot_computer_vm_name("bea").unwrap());
        for name in [BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM, &ada, &bea, "user-other-macos"] {
            context.leave_vm(name, "macOS");
        }
        context.shared.lume.leave_running(&ada);
        let images = context.root().join("restore-images");
        std::fs::create_dir_all(&images).unwrap();
        let installer = images.join("UniversalMac_25G83_Restore.ipsw.part");
        std::fs::write(&installer, vec![2; 128 * 1024]).unwrap();
        let mut state = macos_state(&["ada", "bea"]);
        state["setup"]["ipswPath"] = json!(installer);
        context.save(&state);
        context.shared.secrets.set_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET, LEGACY_PASSWORD);

        context.host.reconcile().await.unwrap();
        assert_eq!(context.vm_names(), ["user-other-macos"], "another app's VM stays");
        assert!(!installer.exists());
        assert!(!context.shared.secrets.has(BOT_COMPUTER_GUEST_PASSWORD_SECRET));
        let after = context.host.status().await.unwrap();
        assert_eq!(after.setup, BotComputerSetupState::NotSetUp);
        assert!(after.migration_notice.expect("Settings says what happened").freed_bytes > 0);
        let bots: Vec<&str> = after.computers.iter().map(|computer| computer.bot_id.as_str()).collect();
        assert_eq!(bots, ["ada", "bea"], "each Bot still has a computer");
        assert!(after.computers.iter().all(|computer| computer.state == BotComputerRunState::Stopped));
        let note = |bot_id: &str| (bot_id.to_owned(), BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE.to_owned());
        assert_eq!(notes(&context), [note("ada"), note("bea")]);
        assert!(context.fetches().is_empty(), "a launch downloads nothing");
        assert!(!context.ops().iter().any(|op| op == "create" || op == "run"), "and starts nothing");

        // The next launch does none of it again.
        context.host.reconcile().await.unwrap();
        assert_eq!(notes(&context).len(), 2);
        assert_eq!(context.vm_names(), ["user-other-macos"]);
        let refused = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(refused.code, BotComputerErrorCode::NotSetUp);
        assert!(refused.message.contains("now run Linux"), "{}", refused.message);

        context.host.dismiss_migration_notice().await.unwrap();
        for host in [context.host.clone(), context.relaunch_default()] {
            assert_eq!(host.status().await.unwrap().migration_notice, None);
        }

        // After Set up, Ada's next call makes her Linux computer and starts it.
        set_up(&context).await;
        assert_eq!(start(&context.host, "ada").await.unwrap().vm_name, ada);
        let computer = context.host.computer("ada").await.unwrap();
        assert_eq!((computer.state, computer.base_build.as_str()), (BotComputerRunState::Running, "20261123-2671"));
        assert!(!context.vm_names().contains(&bea), "Bea's waits until she needs it");
    })
    .await;
}

/// main: reconcile does not migrate or show a notice on a fresh install or an existing Linux base
#[tokio::test]
async fn a_new_install_and_one_already_on_linux_have_nothing_removed() {
    with_host(Overrides::default(), |context| async move {
        context.host.reconcile().await.unwrap();
        assert!(context.calls().is_empty());
        assert_eq!(context.host.status().await.unwrap().migration_notice, None);
    })
    .await;
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let relaunched = context.relaunch_default();
        relaunched.reconcile().await.unwrap();
        assert!(is_ready(&relaunched).await);
        assert_eq!(relaunched.status().await.unwrap().migration_notice, None);
        assert_eq!(context.vm_names(), [BOT_COMPUTER_BASE_VM.to_owned(), bot_computer_vm_name("ada").unwrap()]);
        assert!(notes(&context).is_empty());
    })
    .await;
}

/// main: first-launch macOS cleanup retries cleanly after lume ls or delete failure without duplicating Bot notes or miscounting freedBytes
#[tokio::test]
async fn a_removal_that_lume_cut_short_is_finished_by_a_later_launch() {
    with_host(Overrides::default(), |context| async move {
        let ada = bot_computer_vm_name("ada").unwrap();
        for name in [BOT_COMPUTER_BASE_VM, &ada] {
            context.leave_vm(name, "macOS");
        }
        context.save(&macos_state(&["ada"]));
        let notice = || async { context.host.status().await.unwrap().migration_notice };

        context.config().list_fails = true;
        context.host.reconcile().await.unwrap();
        assert_eq!(context.vm_names(), [BOT_COMPUTER_BASE_VM, &ada]);
        assert_eq!(notice().await, None);
        assert!(notes(&context).is_empty());

        context.config().list_fails = false;
        context.config().delete_fails.insert(ada.clone());
        context.host.reconcile().await.unwrap();
        assert_eq!(context.vm_names(), std::slice::from_ref(&ada));
        assert_eq!(notice().await, None, "the notice waits until all of them are gone");
        assert_eq!(context.shared.notes.bots(), ["ada"]);

        context.config().delete_fails.clear();
        context.host.reconcile().await.unwrap();
        assert!(context.vm_names().is_empty());
        assert!(notice().await.unwrap().freed_bytes >= 128 * 1024, "it counts both launches");
        assert_eq!(context.shared.notes.bots(), ["ada"], "Ada was told once");
    })
    .await;
}

/// main: reconcile on a Linux install with a missing base preserves guestOs, never triggers bogus macOS migration, and recovers aiden-base-next
#[tokio::test]
async fn a_linux_install_that_lost_its_base_keeps_its_computers_or_takes_the_finished_update() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.shared.lume.forget(BOT_COMPUTER_BASE_VM).unwrap();
        let relaunched = context.relaunch_default();
        relaunched.reconcile().await.unwrap();
        let status = relaunched.status().await.unwrap();
        assert_eq!(status.setup, BotComputerSetupState::NotSetUp);
        assert_eq!(status.migration_notice, None);
        assert_eq!(context.vm_names(), [BOT_COMPUTER_SHARED_VM]);
        let saved = context.saved();
        assert_eq!(saved["setup"]["guestOs"], "linux");
        assert_eq!(saved["vms"][BOT_COMPUTER_SHARED_ID].get("migratedFromMacos"), None);
        assert!(notes(&context).is_empty());
    })
    .await;
    // Update base was cut off after it deleted the old base.
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        let base = context.shared.lume.forget(BOT_COMPUTER_BASE_VM).unwrap();
        context.shared.lume.remember(BOT_COMPUTER_STAGING_BASE_VM, base);
        let relaunched = context.relaunch_default();
        relaunched.reconcile().await.unwrap();
        assert!(is_ready(&relaunched).await);
        assert_eq!(context.vm_names(), [BOT_COMPUTER_BASE_VM]);
    })
    .await;
}

/// main: unmigrated legacy macOS state never fails open as Ready before reconcile, and Set up preserves partial macOS migration
#[tokio::test]
async fn a_macos_base_never_counts_as_ready_and_set_up_leaves_an_unfinished_removal_to_finish() {
    with_host(Overrides::default(), |context| async move {
        context.leave_vm(&bot_computer_vm_name("ada").unwrap(), "macOS");
        context.save(&macos_state(&["ada"]));
        assert!(!context.host.base_ready().await);
        assert_eq!(context.host.status().await.unwrap().setup, BotComputerSetupState::NotSetUp);
        assert_code(start(&context.host, "ada").await, BotComputerErrorCode::NotSetUp);
        assert!(context.calls().is_empty(), "nothing asked Lume to run it");

        context.save(&json!({ "version": 1, "setup": {}, "macosMigration": { "freedBytes": 4_096 } }));
        set_up_shared(&context).await;
        let migration = context.saved()["macosMigration"].clone();
        assert_eq!(migration.get("completedAt"), None);
        assert_eq!(migration["freedBytes"], 4_096);
        assert_eq!(context.host.status().await.unwrap().migration_notice, None);
    })
    .await;
}

/// main: macOS migration retries failed secret cleanup and Bot memory notes without duplicating delivered notes
#[tokio::test]
async fn a_password_or_note_that_failed_is_tried_again_and_set_up_never_reuses_the_old_password() {
    with_host(Overrides::default(), |context| async move {
        context.save(&macos_state(&["ada", "ben"]));
        let (secrets, writer) = (&context.shared.secrets, &context.shared.notes);
        secrets.set_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET, LEGACY_PASSWORD);
        secrets.delete_fails.store(true, Ordering::SeqCst);
        writer.refuse.lock().unwrap().insert("ben".to_owned());

        context.host.reconcile().await.unwrap();
        let first = context.saved();
        assert_eq!(first["macosMigration"].get("completedAt"), None, "it isn't over yet");
        assert_eq!(first["macosMigration"]["pendingSecretCleanup"], true);
        assert_eq!(first["macosMigration"]["pendingMigrationNotes"], json!(["ben"]));
        for bot_id in ["ada", "ben"] {
            // An Aiden from before the pool reads this copy.
            assert_eq!(first["computers"][bot_id]["migratedFromMacos"], true);
        }
        assert_eq!(writer.bots(), ["ada"]);
        assert!(secrets.has(BOT_COMPUTER_GUEST_PASSWORD_SECRET));

        secrets.delete_fails.store(false, Ordering::SeqCst);
        writer.refuse.lock().unwrap().clear();
        for _ in 0..2 {
            context.host.reconcile().await.unwrap();
            assert!(!secrets.has(BOT_COMPUTER_GUEST_PASSWORD_SECRET));
            let migration = context.saved()["macosMigration"].clone();
            assert!(migration["completedAt"].is_u64());
            assert_eq!(migration.get("pendingSecretCleanup"), None);
            assert_eq!(migration.get("pendingMigrationNotes"), None);
            assert_eq!(writer.bots(), ["ada", "ben"], "each Bot was told once");
        }

        // Set up runs before a launch got to delete the old password.
        secrets.set_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET, LEGACY_PASSWORD);
        let mut state = context.saved();
        state["macosMigration"] = json!({ "freedBytes": 0, "pendingSecretCleanup": true });
        context.save(&state);
        set_up(&context).await;
        assert_ne!(secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap(), LEGACY_PASSWORD);
    })
    .await;
}
