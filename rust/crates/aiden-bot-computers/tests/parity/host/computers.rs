//! port-of: main/services/bot-computers/host.test.ts
//! Giving, resetting and deleting computers, and what a launch puts right.

use super::*;

/// ts: give, run, stop and delete a Bot's computer; delete is idempotent
#[tokio::test]
async fn give_run_stop_and_delete_a_bots_computer_delete_is_idempotent() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let given = context.host.give("ada").await.unwrap();
        assert_eq!(given.vm_name, bot_computer_vm_name("ada").unwrap());
        assert_eq!(given.state, BotComputerRunState::Stopped);
        assert!(context.dir().join("bots").join("ada").join("Computer").exists());
        assert_eq!(
            context.host.give("ada").await.unwrap().vm_name,
            given.vm_name,
            "giving twice keeps the same computer"
        );

        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let connection = context
            .host
            .ensure_running_with_progress("ada", BotComputerStartReason::Tool, None, Some(progress_cb))
            .await
            .unwrap();
        assert_eq!(*progress.lock().unwrap(), vec!["Starting Ada's computer…".to_owned()]);
        assert_eq!(connection.vnc.host, "127.0.0.1");
        assert_eq!(connection.vnc.password.len(), 32);
        assert!(connection.vnc.password.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(connection.ssh.user, "lume");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Running);
        assert!(context.vm_running(&given.vm_name));
        let run = context
            .calls()
            .into_iter()
            .find(|call| call.op.as_deref() == Some("run") && call.args.iter().any(|arg| arg == &given.vm_name))
            .unwrap();
        assert_eq!(
            arg_after(&run, "--shared-dir").map(str::to_owned),
            Some(format!("{}:rw", context.dir().join("bots").join("ada").join("Computer").display()))
        );
        let second = start(&context.host, "ada").await.unwrap();
        assert_eq!(second.vnc.port, connection.vnc.port, "a running computer is reused");

        let result = context.host.run_guest_command("ada", "sw_vers", 5_000, 1024, None).await.unwrap();
        assert_eq!(result.stdout, "guest says hi\n");
        let last_ssh = context.shared.ssh_calls.lock().unwrap().last().cloned().unwrap();
        assert!(last_ssh.args.last().unwrap().contains("sw_vers"));

        context.host.activity().set("ada", Some("Ada is using the computer: Open Safari"));
        assert_eq!(
            context.host.computer("ada").await.unwrap().activity.as_deref(),
            Some("Ada is using the computer: Open Safari")
        );
        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        let stopped = context.host.computer("ada").await.unwrap();
        assert_eq!(stopped.state, BotComputerRunState::Stopped);
        assert_eq!(stopped.activity, None, "what the Bot was doing ends with the run");
        assert!(!context.vm_running(&given.vm_name));

        context.host.ensure_running("ada", BotComputerStartReason::Viewer, None).await.unwrap();
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(context.host.computer("ada").await.is_none());
        assert!(!context.vm_running(&given.vm_name));
        context.host.delete_for_bot("ada").await.unwrap();
        context.host.delete_for_bot("never-had-one").await.unwrap();
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::NoComputer);
    })
    .await;
}

/// ts: a Bot whose Computer folder path holds a colon is refused a computer before anything is made
#[tokio::test]
async fn a_bot_whose_computer_folder_path_holds_a_colon_is_refused_a_computer_before_anything_is_made() {
    let colon_dir = tempfile::tempdir().unwrap();
    let colon_path = colon_dir.path().to_path_buf();
    struct ColonDir(PathBuf);
    #[async_trait]
    impl BotComputerDirProvider for ColonDir {
        async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
            Ok(self.0.join(format!("bot:{bot_id}")).join("Computer"))
        }
    }
    with_host(
        Overrides { bot_computer_dir: Some(Arc::new(ColonDir(colon_path))), ..Default::default() },
        |context| async move {
            set_up(&context).await;
            let err = context.host.give("ada").await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::Invalid);
            assert!(err.message.contains("colon"), "message: {}", err.message);
            assert!(!context.calls().iter().any(|call| call.op.as_deref() == Some("clone")));
            assert!(context.host.computer("ada").await.is_none());
        },
    )
    .await;
}

/// ts: a Bot call that waited for Give back starts nothing while Reset, Delete or Remove everything replaces the computer
#[tokio::test]
async fn a_bot_call_that_waited_for_give_back_starts_nothing_while_reset_delete_or_remove_everything_replaces_the_computer()
 {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        start(&context.host, "ada").await.unwrap();
        let cli_len = || context.cli_calls().len();

        // Reset stops the computer, which gives it back to the Bot, then copies the base afresh.
        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        let host_wait = context.host.clone();
        let after_reset = tokio::spawn(async move { bot_call_after_give_back(host_wait).await });
        let reset = context.host.reset("ada", false).await.unwrap();
        assert!(!reset.outdated);
        let connection = after_reset.await.unwrap().unwrap();
        let ops: Vec<String> = context.cli_calls().into_iter().filter_map(|call| call.op).collect();
        let last_clone = ops.iter().rposition(|op| op == "clone").unwrap();
        let last_run = ops.iter().rposition(|op| op == "run").unwrap();
        assert!(last_clone < last_run, "the Bot's call starts the fresh copy, after it was made");
        assert!(context.vm_running(&vm_name));
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.password, connection.vnc.password);

        // Deleting the Bot's computer, then Remove everything: the waiting call finds no computer,
        // and nothing starts while the VM or its files go.
        for what in ["delete", "remove everything"] {
            if context.host.computer("ada").await.is_none() {
                context.host.give("ada").await.unwrap();
                start(&context.host, "ada").await.unwrap();
            }
            context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
            let host_wait = context.host.clone();
            let waiting = tokio::spawn(async move { bot_call_after_give_back(host_wait).await });
            let before = cli_len();
            if what == "delete" {
                context.host.delete_for_bot("ada").await.unwrap();
            } else {
                context.host.remove_everything().await.unwrap();
            }
            let outcome = waiting.await.unwrap();
            assert_eq!(outcome.unwrap_err().code, BotComputerErrorCode::NoComputer, "{what}");
            let runs_after =
                context.cli_calls().into_iter().skip(before).filter(|call| call.op.as_deref() == Some("run")).count();
            assert_eq!(runs_after, 0, "no computer starts during {what}");
            assert!(!context.vm_running(&vm_name), "{what}");
        }
    })
    .await;
}

/// ts: Give, Reset, Delete and Remove everything of a computer take turns in the order they were asked for
#[tokio::test]
async fn give_reset_delete_and_remove_everything_of_a_computer_take_turns_in_the_order_they_were_asked_for() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = bot_computer_vm_name("ada").unwrap();
        let clones = || context.cli_calls().into_iter().filter(|call| call.op.as_deref() == Some("clone")).count();
        context.host.give("ada").await.unwrap();

        // Delete while Reset copies the base: Reset finishes, then Delete removes the fresh copy.
        context.config().clone_delay_ms = 300;
        let mut copies = clones();
        let host = context.host.clone();
        let resetting = tokio::spawn(async move { host.reset("ada", false).await });
        wait_until("Reset's copy", || clones() > copies).await;
        context.host.delete_for_bot("ada").await.unwrap();
        assert_eq!(resetting.await.unwrap().unwrap().vm_name, vm_name);
        assert!(context.host.computer("ada").await.is_none(), "the deleted computer stays deleted");
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);

        // Delete while Give copies the base: the computer Give made is the one deleted.
        copies = clones();
        let host = context.host.clone();
        let giving = tokio::spawn(async move { host.give("ada").await });
        wait_until("Give's copy", || clones() > copies).await;
        context.host.delete_for_bot("ada").await.unwrap();
        assert_eq!(giving.await.unwrap().unwrap().vm_name, vm_name);
        assert!(context.host.computer("ada").await.is_none());
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);

        // Remove everything while Reset copies: Reset finishes first, and a Give asked for afterwards finds nothing set up.
        context.config().clone_delay_ms = 0;
        context.host.give("ada").await.unwrap();
        context.config().clone_delay_ms = 300;
        copies = clones();
        let host = context.host.clone();
        let late_reset = tokio::spawn(async move { host.reset("ada", false).await });
        wait_until("Reset's copy", || clones() > copies).await;
        let host_remove = context.host.clone();
        let removing = tokio::spawn(async move { host_remove.remove_everything().await });
        let host_give = context.host.clone();
        let given_after = tokio::spawn(async move { host_give.give("ben").await });
        removing.await.unwrap().unwrap();
        assert_eq!(late_reset.await.unwrap().unwrap().vm_name, vm_name);
        let err = given_after.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::NotSetUp);
        assert!(context.host.status().await.unwrap().computers.is_empty());
        assert!(!context.root().join("vms").exists(), "no VM is left or made again");
    })
    .await;
}

/// ts: Remove everything deletes every VM, the keys, the guest password and the state
#[tokio::test]
async fn remove_everything_deletes_every_vm_the_keys_the_guest_password_and_the_state() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        context.shared.secrets.set_sync("aiden-internal:other", "kept");
        context.host.remove_everything().await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert!(!context.root().join("vms").exists());
        assert!(!context.root().join("id_ed25519").exists());
        assert!(!context.root().join("known_hosts").exists());
        assert!(!context.shared.secrets.has(BOT_COMPUTER_GUEST_PASSWORD_SECRET));
        assert_eq!(context.shared.secrets.get_sync("aiden-internal:other").as_deref(), Some("kept"));
        let status = context.host.status().await.unwrap();
        assert_eq!(status.setup, BotComputerSetupState::NotSetUp);
        assert!(!context.host.base_ready().await);
        assert!(status.computers.is_empty());
        assert_eq!(context.shared.events.removed.load(Ordering::SeqCst), 1);
        // Reconcile on a removed setup touches nothing.
        let before = context.calls().len();
        context.host.reconcile().await.unwrap();
        assert_eq!(context.calls().len(), before);
    })
    .await;
}

/// ts: deleting a Bot on a Mac that never set up computers leaves no trace and runs no Lume
#[tokio::test]
async fn deleting_a_bot_on_a_mac_that_never_set_up_computers_leaves_no_trace_and_runs_no_lume() {
    with_host(Overrides::default(), |context| async move {
        context.host.delete_for_bot("ada").await.unwrap();
        assert!(!context.root().exists(), "no Bot-computer folder appears in userData");
        assert_eq!(context.calls().len(), 0);
    })
    .await;
}

/// ts: deleting a Bot that never had a computer finishes even when Lume can't run; one with a computer keeps it to retry
#[tokio::test]
async fn deleting_a_bot_that_never_had_a_computer_finishes_even_when_lume_cant_run() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.shutdown(Duration::from_millis(5_000)).await;
        // A later launch where the bundled Lume fails its checks.
        let broken = context.relaunch_with(|spec| {
            spec.lume_error = Some(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                "The packaged computer helper is missing or invalid.",
            ));
        });
        broken.delete_for_bot("ben").await.unwrap();
        assert!(broken.delete_for_bot("ada").await.is_err());
        assert_eq!(
            broken.computer("ada").await.unwrap().vm_name,
            bot_computer_vm_name("ada").unwrap(),
            "Ada's record stays, so Delete Bot retries"
        );

        // Once Lume works again, the retry finishes.
        let fixed = context.relaunch_default();
        fixed.delete_for_bot("ada").await.unwrap();
        assert!(fixed.computer("ada").await.is_none());
        assert_eq!(context.vm_names(), vec![BOT_COMPUTER_BASE_VM.to_owned()]);
    })
    .await;
}

/// ts: Remove everything turns off a computer an earlier launch left running before it deletes its files
#[tokio::test]
async fn remove_everything_turns_off_a_computer_an_earlier_launch_left_running_before_it_deletes_its_files() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        start(&context.host, "ada").await.unwrap();
        let pid = context.vm_pid(&vm_name);
        assert!(pid.is_some());
        // A later launch removes everything before its startup check got to Ada's computer.
        let relaunched = context.relaunch_default();
        relaunched.remove_everything().await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!context.vm_running(&vm_name), "no VM keeps running unseen once Aiden's storage is gone");
        assert!(context.vm_pid(&vm_name).is_none());
    })
    .await;
}

/// ts: reconcile stops VMs an earlier launch left running and reports stale ones for Reset
#[tokio::test]
async fn reconcile_stops_vms_an_earlier_launch_left_running_and_reports_stale_ones_for_reset() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();

        // A relaunch: a new host over the same storage finds Ada's VM running.
        let relaunched = context.relaunch_default();
        context.config().stale.insert(bot_computer_vm_name("ben").unwrap());
        relaunched.reconcile().await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(run_state(&relaunched, "ben").await, BotComputerRunState::Stale);
        let err = relaunched.ensure_running("ben", BotComputerStartReason::Tool, None).await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Stale);

        context.config().stale.remove(&bot_computer_vm_name("ben").unwrap());
        assert_eq!(relaunched.reset("ben", false).await.unwrap().state, BotComputerRunState::Stopped);
        relaunched.shutdown(Duration::from_millis(5_000)).await;
    })
    .await;
}

/// ts: the startup check never stops a computer that is starting, or the base being built
#[tokio::test]
async fn the_startup_check_never_stops_a_computer_that_is_starting_or_the_base_being_built() {
    let gate = Arc::new(StartGate::default());
    let gate_for_test = Arc::clone(&gate);
    with_host(Overrides { vnc_exposed: Some(gate.probe()), ..Default::default() }, |context| async move {
        let gate = gate_for_test;
        // Reconcile runs while Set up provisions the base.
        let building = gate.arm();
        let provisioning = Arc::clone(&gate);
        context.on_ssh(move |args| {
            let gate = Arc::clone(&provisioning);
            let waits = args.iter().any(|arg| arg.contains("cloud-init status --wait"));
            Box::pin(async move {
                if waits {
                    gate.pass().await;
                }
            })
        });
        let host = context.host.clone();
        let setup = tokio::spawn(async move { host.set_up().await });
        let _ = building.at_gate.await;
        context.host.reconcile().await.unwrap();
        let _ = building.release.send(());
        setup.await.unwrap().unwrap();
        *context.shared.ssh_hook.lock().unwrap() = None;
        dedicated(&context).await;
        assert!(is_ready(&context.host).await);

        // And while a Bot's computer is starting, for example one a routine needs at launch.
        context.host.give("ada").await.unwrap();
        let starting = gate.arm();
        let host = context.host.clone();
        let start =
            tokio::spawn(async move { host.ensure_running("ada", BotComputerStartReason::Routine, None).await });
        let _ = starting.at_gate.await;
        context.host.reconcile().await.unwrap();
        let _ = starting.release.send(());
        start.await.unwrap().unwrap();
        assert!(
            context.vm_running(&bot_computer_vm_name("ada").unwrap()),
            "the computer the Bot was given is the one running"
        );
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Running);
    })
    .await;
}
