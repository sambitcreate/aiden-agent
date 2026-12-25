//! port-of: main/services/bot-computers/host.test.ts
//! Launches that are cancelled, fail or are cut off by quitting.

use super::*;

/// ts: a start cancelled or failing after Lume launched the VM turns it off; one Lume can't turn off keeps its place, and one Lume never ran for holds none
#[tokio::test]
async fn a_start_cancelled_or_failing_after_lume_launched_the_vm_turns_it_off() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let launches = || {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == "vnc" && call.name.as_deref() == Some(vm_name.as_str()))
                .count()
        };

        context.config().run_return_delay_ms = 1_000;
        let caller = CancelToken::new();
        let caller_for_task = caller.clone();
        let host_start = context.host.clone();
        let cancelled = tokio::spawn(async move {
            host_start.ensure_running("ada", BotComputerStartReason::Tool, Some(caller_for_task)).await
        });
        wait_until("the detached VM", || launches() == 1).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        assert!(!context.vm_running(&vm_name), "the VM the cancelled start launched is off once Pause returns");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);

        // `run` exits non-zero after it launched the VM.
        context.config().run_return_delay_ms = 0;
        context.config().run_fails_late.insert(vm_name.clone());
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::StartFailed);
        assert_eq!(launches(), 2);
        assert!(!context.vm_running(&vm_name));
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);

        // When even the forced stop fails, the computer reads running, with no connection to use, and keeps its place.
        context.config().stop_fails.insert(vm_name.clone());
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::StartFailed);
        assert!(context.vm_running(&vm_name));
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Running);
        assert!(context.host.running_connection("ada").is_none());
        let err = context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(err.message.contains("couldn't stop Ada's computer"), "message: {}", err.message);
        assert_eq!(
            run_state(&context.host, "ada").await,
            BotComputerRunState::Running,
            "a Pause that couldn't turn it off doesn't call it stopped"
        );
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(err.message.contains("couldn't stop Ada's computer"), "Ada's next start turns it off first");
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), ..Default::default() })
            .await
            .unwrap();
        context.host.give("ben").await.unwrap();
        let err = start(&context.host, "ben").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(
            err.message.contains("couldn't stop Ada's computer"),
            "Ben's start needs the place Ada's VM still holds: {}",
            err.message
        );
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()));

        // Once Lume can stop it, Ada's next start turns it off first and starts afresh.
        context.config().stop_fails.remove(&vm_name);
        context.config().run_fails_late.remove(&vm_name);
        let connection = start(&context.host, "ada").await.unwrap();
        assert_eq!(launches(), 4);
        assert!(context.vm_running(&vm_name));
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.password, connection.vnc.password);

        // A Lume that can't be started at all launched nothing: Ben's start fails and holds no place.
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        context.shared.lume.missing.store(true, Ordering::SeqCst);
        let err = start(&context.host, "ben").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert_eq!(
            run_state(&context.host, "ben").await,
            BotComputerRunState::Stopped,
            "Ben's computer gives up the place it never used"
        );
        context.shared.lume.missing.store(false, Ordering::SeqCst);
        start(&context.host, "ada").await.unwrap();
        assert!(context.vm_running(&vm_name), "the one place is free for Ada");
    })
    .await;
}

/// ts: a start cancelled while the VM Lume launched is still coming up turns it off once it is up, before Pause returns
#[tokio::test]
async fn a_start_cancelled_while_the_vm_lume_launched_is_still_coming_up_turns_it_off_once_it_is_up_before_pause_returns()
 {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let logged = |kind: &str| -> Vec<LoggedCall> {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == kind && call.name.as_deref() == Some(vm_name.as_str()))
                .collect()
        };
        context.config().boot_delay_ms = 1_000;

        // Cancelled once the VM's process exists, while `run` is still returning.
        context.config().run_return_delay_ms = 300;
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled =
            tokio::spawn(async move { host.ensure_running("ada", BotComputerStartReason::Tool, Some(token)).await });
        wait_until("the VM's process", || logged("spawned").len() == 1).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        assert_eq!(
            run_state(&context.host, "ada").await,
            BotComputerRunState::Starting,
            "it keeps its place while its VM may come up"
        );
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 1).await;
        assert!(!context.vm_running(&vm_name), "the VM that came up after the cancel is off once Pause returns");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);

        // Cancelled after `run` returned, while Aiden asks Lume whether the VM is up yet.
        context.config().run_return_delay_ms = 0;
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled =
            tokio::spawn(async move { host.ensure_running("ada", BotComputerStartReason::Tool, Some(token)).await });
        wait_until("the VM's process", || logged("spawned").len() == 2).await;
        let spawned_at = last(&logged("spawned")).unwrap().at;
        wait_until("the first check", || {
            context.calls().iter().any(|call| call.op.as_deref() == Some("get") && call.at >= spawned_at)
        })
        .await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 2).await;
        assert!(!context.vm_running(&vm_name));
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);

        // Cancelled while `run` is still returning, and Lume's forced stop of the VM that is still
        // coming up fails without saying why, while Lume says it isn't running.
        context.config().stop_fails_booting.insert(vm_name.clone());
        context.config().run_return_delay_ms = 300;
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled =
            tokio::spawn(async move { host.ensure_running("ada", BotComputerStartReason::Tool, Some(token)).await });
        wait_until("the VM's process", || logged("spawned").len() == 3).await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        wait_until("the VM to come up", || logged("vnc").len() == 3).await;
        assert!(!context.vm_running(&vm_name), "a stop that failed while the VM was coming up doesn't end the watch");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        context.config().stop_fails_booting.remove(&vm_name);
        context.config().run_return_delay_ms = 0;

        // Started again, it comes up as usual.
        start(&context.host, "ada").await.unwrap();
        assert!(context.vm_running(&vm_name));
    })
    .await;
}

/// ts: Lume's VM-limit failure becomes a clear message, and the slot is released
#[tokio::test]
async fn lumes_vm_limit_failure_becomes_a_clear_message_and_the_slot_is_released() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        // Another app holds the second place.
        context.config().limit = 1;
        let err = start(&context.host, "ben").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VmLimit);
        assert!(err.message.contains("available slot"), "message: {}", err.message);
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: a start Lume refused, or whose launch Lume's log says failed, is turned off once without waiting for a VM that can't come up
#[tokio::test]
async fn a_start_lume_refused_or_whose_launch_lume_log_says_failed_is_turned_off_once() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let stops_since = |from: usize| -> usize {
            context.calls().into_iter().skip(from).filter(|call| call.op.as_deref() == Some("stop")).count()
        };

        // Lume refuses to run a computer it says is still being made, so it launched nothing.
        context.config().stale.insert(vm_name.clone());
        let from = context.calls().len();
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Stale);
        assert_eq!(stops_since(from), 1, "one forced stop, in case anything was left on, and no watching");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        context.config().stale.remove(&vm_name);

        // Another app holds the second place, so Lume's background launch fails and its log says so
        // while `run` is still returning. The start's only caller has cancelled by then, and Pause follows.
        context.host.give("ben").await.unwrap();
        start(&context.host, "ben").await.unwrap();
        context.config().limit = 1;
        context.config().run_return_delay_ms = 500;
        let from = context.calls().len();
        let caller = CancelToken::new();
        let token = caller.clone();
        let host = context.host.clone();
        let cancelled =
            tokio::spawn(async move { host.ensure_running("ada", BotComputerStartReason::Tool, Some(token)).await });
        wait_until("Lume's run", || {
            context.calls().into_iter().skip(from).any(|call| call.op.as_deref() == Some("run"))
        })
        .await;
        caller.cancel();
        let err = cancelled.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        assert_eq!(stops_since(from), 1, "the log's error ends the watch at once");
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Running);
    })
    .await;
}

/// ts: quitting stops every running computer inside its budget, and nothing starts afterwards
#[tokio::test]
async fn quitting_stops_every_running_computer_inside_its_budget_and_nothing_starts_afterwards() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), ..Default::default() })
            .await
            .unwrap();
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let host = context.host.clone();
        let waiting =
            tokio::spawn(
                async move { host.ensure_running("ben", BotComputerStartReason::Routine, None).await.map(|_| ()) },
            );
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::WaitingForSlot);

        context.config().stop_delay_ms = 1_500;
        let started = Instant::now();
        context.host.shutdown(Duration::from_millis(300)).await;
        assert!(
            started.elapsed() < Duration::from_millis(1_200),
            "shutdown returned at its deadline ({} ms)",
            started.elapsed().as_millis()
        );
        assert!(waiting.await.unwrap().is_err(), "the waiting start gives up");
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Busy);

        wait_until("the forced stop to land", || !context.vm_running(&bot_computer_vm_name("ada").unwrap())).await;
        let stop = context
            .cli_calls()
            .into_iter()
            .find(|call| {
                call.op.as_deref() == Some("stop")
                    && call.args.iter().any(|arg| arg == &bot_computer_vm_name("ada").unwrap())
            })
            .unwrap();
        assert!(
            stop.args.iter().any(|arg| arg == "--force"),
            "quit powers the computer off rather than waiting on the guest"
        );
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()), "the waiting computer never started");
        context.config().stop_delay_ms = 0;
    })
    .await;
}

/// ts: quitting while Lume's run is still starting up leaves no computer running after Aiden has gone
#[tokio::test]
async fn quitting_while_lumes_run_is_still_starting_up_leaves_no_computer_running_after_aiden_has_gone() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let vm_name = bot_computer_vm_name("ada").unwrap();
        context.host.shutdown(Duration::from_millis(5_000)).await;
        context.config().run_launch_delay_ms = 1_500;
        let runs = || context.cli_calls().into_iter().filter(|call| call.op.as_deref() == Some("run")).count();
        let before = runs();
        let aiden = context.relaunch_with(|spec| spec.launch_settle_ms = Some(100));
        let host_start = aiden.clone();
        let start_task =
            tokio::spawn(async move { host_start.ensure_running("ada", BotComputerStartReason::Tool, None).await });
        wait_until("Lume's run to begin", || runs() > before).await;
        let run = last(&context.cli_calls().into_iter().filter(|c| c.op.as_deref() == Some("run")).collect::<Vec<_>>())
            .cloned()
            .unwrap();
        assert!(run.pid.is_some(), "Lume's run had begun when Aiden quit");
        let run_at = run.at;
        aiden.shutdown(Duration::from_millis(300)).await;
        let outcome = start_task.await.unwrap();
        assert!(outcome.is_err(), "the start gives up when Aiden quits");

        // Aiden has gone. Wait until Lume's run would have launched the computer and it would be up.
        let wait_ms = (run_at + 1_500 + 1_000).saturating_sub(wall_ms());
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        assert!(!context.vm_running(&vm_name), "no computer comes up after Aiden has quit");
        let launched: Vec<LoggedCall> = context
            .calls()
            .into_iter()
            .filter(|call| {
                call.kind == "spawned" && call.name.as_deref() == Some(vm_name.as_str()) && call.at >= run_at
            })
            .collect();
        assert!(launched.is_empty(), "nothing the quitting launch started is still running");
        context.config().run_launch_delay_ms = 0;
    })
    .await;
}

/// ts: quitting while Lume's run is launching a computer that is still coming up turns it off before Aiden has gone
#[tokio::test]
async fn quitting_while_lumes_run_is_launching_a_computer_that_is_still_coming_up_turns_it_off_before_aiden_has_gone() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let logged = |kind: &str| -> Vec<LoggedCall> {
            context
                .calls()
                .into_iter()
                .filter(|call| call.kind == kind && call.name.as_deref() == Some(vm_name.as_str()))
                .collect()
        };
        let boot_delay_ms = 400;
        let budget_ms = 4_000;
        context.config().boot_delay_ms = boot_delay_ms;
        context.config().run_return_delay_ms = 6_000;
        let host_start = context.host.clone();
        let starting = tokio::spawn(async move {
            host_start.ensure_running("ada", BotComputerStartReason::Tool, None).await.map(|_| ())
        });
        wait_until("the VM's process", || logged("spawned").len() == 1).await;
        let spawned = logged("spawned").remove(0);
        let run = context.cli_calls().into_iter().rev().find(|call| call.op.as_deref() == Some("run")).unwrap();
        assert!(run.pid.is_some());

        let quit_at = Instant::now();
        context.host.shutdown(Duration::from_millis(budget_ms)).await;
        assert!(
            quit_at.elapsed() < Duration::from_millis(budget_ms - 500),
            "quit returned once the computer was off ({} ms)",
            quit_at.elapsed().as_millis()
        );
        assert!(starting.await.unwrap().is_err(), "the start gives up");
        assert!(!context.vm_running(&vm_name), "the computer is off when quit returns");

        let wait_ms = (spawned.at + boot_delay_ms + 1_000).saturating_sub(wall_ms());
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        assert!(!context.vm_running(&vm_name));
        assert!(!context.vm_running(&vm_name), "the VM's process has ended");
        context.config().boot_delay_ms = 0;
        context.config().run_return_delay_ms = 0;
    })
    .await;
}

/// main: Lume's low-disk refusal during start or base create becomes a clear message and releases the slot
#[tokio::test]
async fn too_little_disk_space_for_lume_says_so_and_frees_the_place() {
    with_host(Overrides::default(), |context| async move {
        context.config().low_disk.insert(BOT_COMPUTER_BASE_VM.to_owned());
        let refused = context.host.set_up().await.unwrap_err();
        assert_eq!(refused.code, BotComputerErrorCode::LowDisk);
        assert!(refused.message.contains("free disk space"), "{}", refused.message);
        assert!(matches!(context.host.status().await.unwrap().setup, BotComputerSetupState::Failed { .. }));

        context.config().low_disk.clear();
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        context.config().low_disk.insert(vm_name);
        let stops = call_op(&context.calls(), "stop").len();
        let refused = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(refused.code, BotComputerErrorCode::LowDisk);
        assert!(refused.message.contains("Ada's computer"), "{}", refused.message);
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert_eq!(call_op(&context.calls(), "stop").len(), stops + 1, "Lume's log ends the watch at once");
    })
    .await;
}
