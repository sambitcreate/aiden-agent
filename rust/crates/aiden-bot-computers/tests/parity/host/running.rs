//! port-of: main/services/bot-computers/host.test.ts
//! Starting and stopping computers, the running limit and the idle stop.

use super::*;

/// ts: at the cap the least recently used idle computer stops; with none idle, the start waits
#[tokio::test]
async fn at_the_cap_the_least_recently_used_idle_computer_stops_with_none_idle_the_start_waits() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        for bot_id in ["ada", "ben", "cyd"] {
            context.host.give(bot_id).await.unwrap();
        }
        start(&context.host, "ada").await.unwrap();
        context.advance(30_000);
        start(&context.host, "ben").await.unwrap();
        context.advance(5 * 60_000);
        context.host.touch("ben");
        context.advance(2 * 60_000);

        start(&context.host, "cyd").await.unwrap();
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Running);

        context.host.touch("ben");
        context.host.touch("cyd");
        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let host_for_waiting = context.host.clone();
        let waiting = tokio::spawn(async move {
            host_for_waiting
                .ensure_running_with_progress("ada", BotComputerStartReason::Routine, None, Some(progress_cb))
                .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::WaitingForSlot);
        assert_eq!(*progress.lock().unwrap(), vec!["Waiting for another Bot's computer".to_owned()]);
        context.host.stop("cyd", BotComputerStopReason::Person).await.unwrap();
        let _ = waiting.await.unwrap().unwrap();
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Running);
        assert_eq!(
            *progress.lock().unwrap(),
            vec!["Waiting for another Bot's computer".to_owned(), "Starting Ada's computer…".to_owned()]
        );

        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), ..Default::default() })
            .await
            .unwrap();
        let err = context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(5), ..Default::default() })
            .await
            .unwrap_err();
        assert!(err.message.contains("At most 4"), "message: {}", err.message);
    })
    .await;
}

/// ts: idle stop fires after the idle time, but not while the person has control
#[tokio::test]
async fn idle_stop_fires_after_the_idle_time_but_not_while_the_person_has_control() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let timer = context.last_active_idle().expect("idle timer armed");
        assert_eq!(timer.ms, 10 * 60_000);

        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        timer.callback();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Running);
        assert_eq!(context.host.computer("ada").await.unwrap().controller, BotComputerController::Person);

        context.host.control().give_back("ada");
        let rearmed = context.last_active_idle().expect("idle timer rearmed");
        assert!(!Arc::ptr_eq(&rearmed, &timer));
        rearmed.callback();
        for _ in 0..100 {
            if run_state(&context.host, "ada").await == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: a computer that stops while the person holds it goes back to the Bot, unless a sign-in card holds it
#[tokio::test]
async fn a_computer_that_stops_while_the_person_holds_it_goes_back_to_the_bot_unless_a_sign_in_card_holds_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.ensure_running("ada", BotComputerStartReason::Viewer, None).await.unwrap();
        context.host.control().take_over("ada", BotComputerTakeOverSource::Viewer);
        let resumed = Arc::new(AtomicBool::new(false));
        let resumed_flag = Arc::clone(&resumed);
        let control = context.host.control();
        let waiter = tokio::spawn(async move {
            let _ = control.wait_for_bot("ada", None).await;
            resumed_flag.store(true, Ordering::SeqCst);
        });

        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            context.host.computer("ada").await.unwrap().controller,
            BotComputerController::Bot,
            "nobody can use a computer that is off"
        );
        waiter.await.unwrap();
        assert!(
            resumed.load(Ordering::SeqCst),
            "the waiting call goes on instead of waiting for a Give back the tab can't offer"
        );

        context.host.ensure_running("ada", BotComputerStartReason::Viewer, None).await.unwrap();
        context.advance(2 * 60_000);
        context.last_active_idle().unwrap().callback();
        for _ in 0..100 {
            if run_state(&context.host, "ada").await == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped, "the idle stop");

        context.host.ensure_running("ada", BotComputerStartReason::Viewer, None).await.unwrap();
        context.host.control().take_over("ada", BotComputerTakeOverSource::SignIn);
        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        assert_eq!(context.host.computer("ada").await.unwrap().controller, BotComputerController::Person);
        assert_eq!(context.host.control().taken_over_by("ada"), Some(BotComputerTakeOverSource::SignIn));
    })
    .await;
}

/// ts: a stop Lume fails to carry out leaves the computer running, as Lume reports it
#[tokio::test]
async fn a_stop_lume_fails_to_carry_out_leaves_the_computer_running_as_lume_reports_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        let vm_name = context.host.give("ada").await.unwrap().vm_name;
        let connection = start(&context.host, "ada").await.unwrap();
        context.config().stop_fails.insert(vm_name.clone());
        let err = context.host.stop("ada", BotComputerStopReason::Person).await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
        assert!(context.vm_running(&vm_name));
        assert_eq!(
            run_state(&context.host, "ada").await,
            BotComputerRunState::Running,
            "still running, still taking its place"
        );
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.port, connection.vnc.port);
        let again = start(&context.host, "ada").await.unwrap();
        assert_eq!(again.vnc.password, connection.vnc.password, "no second start");

        context.config().stop_fails.remove(&vm_name);
        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        assert!(!context.vm_running(&vm_name));
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert!(context.host.running_connection("ada").is_none());
    })
    .await;
}

/// ts: pausing a Bot stops its computer, including one still waiting for a slot
#[tokio::test]
async fn pausing_a_bot_stops_its_computer_including_one_still_waiting_for_a_slot() {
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
        let waiting = tokio::spawn(async move { start(&host, "ben").await });
        tokio::time::sleep(Duration::from_millis(60)).await;
        context.host.stop("ben", BotComputerStopReason::Pause).await.unwrap();
        let err = waiting.await.unwrap().unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Cancelled);
        context.host.stop("ada", BotComputerStopReason::Pause).await.unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Stopped);
    })
    .await;
}

/// ts: a VNC endpoint off loopback, or one reachable from the network, is refused and the VM stopped
#[tokio::test]
async fn a_vnc_endpoint_off_loopback_or_one_reachable_from_the_network_is_refused_and_the_vm_stopped() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        *context.shared.tunnels.host.lock().unwrap() = "192.168.1.20";
        let err = start(&context.host, "ada").await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VncNotLoopback);
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
    })
    .await;
    let exposed = Arc::new(AtomicBool::new(false));
    let exposed_for_probe = Arc::clone(&exposed);
    with_host(
        Overrides { vnc_exposed: Some(Arc::new(FlagExposure(exposed_for_probe))), ..Default::default() },
        |context| async move {
            set_up(&context).await;
            context.host.give("ada").await.unwrap();
            // Reported as 127.0.0.1, but the port answers on another interface.
            exposed.store(true, Ordering::SeqCst);
            let err = start(&context.host, "ada").await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::VncNotLoopback);
            assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        },
    )
    .await;
}

/// ts: a start two callers share keeps going while either still wants it
#[tokio::test]
async fn a_start_two_callers_share_keeps_going_while_either_still_wants_it() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context
            .host
            .update_settings(BotComputersSettingsPatch { max_running: Some(1), ..Default::default() })
            .await
            .unwrap();
        for bot_id in ["ada", "ben"] {
            context.host.give(bot_id).await.unwrap();
        }
        start(&context.host, "ada").await.unwrap();

        // The person opens Ben's Computer tab, then Ben's own tool call needs the computer too.
        let viewer = CancelToken::new();
        let viewer_token = viewer.clone();
        let host = context.host.clone();
        let from_viewer = tokio::spawn(async move {
            host.ensure_running("ben", BotComputerStartReason::Viewer, Some(viewer_token)).await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let progress: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = Arc::new({
            let progress = Arc::clone(&progress);
            move |text: &str| progress.lock().unwrap().push(text.to_owned())
        });
        let host = context.host.clone();
        let from_tool = tokio::spawn(async move {
            host.ensure_running_with_progress("ben", BotComputerStartReason::Tool, None, Some(progress_cb)).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Closing the tab gives up the viewer's wait, not Ben's.
        viewer.cancel();
        let viewer_outcome = from_viewer.await.unwrap();
        assert_eq!(viewer_outcome.unwrap_err().code, BotComputerErrorCode::Cancelled);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::WaitingForSlot);

        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        let connection = from_tool.await.unwrap().unwrap();
        assert_eq!(connection.vm_name, bot_computer_vm_name("ben").unwrap());
        assert!(
            progress.lock().unwrap().iter().any(|line| line == "Starting Ben's computer…"),
            "the tool call hears the start it joined"
        );

        // When every caller gives up, so does the start.
        context.host.stop("ben", BotComputerStopReason::Person).await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let first = CancelToken::new();
        let second = CancelToken::new();
        let host = context.host.clone();
        let first_token = first.clone();
        let wait_one =
            tokio::spawn(
                async move { host.ensure_running("ben", BotComputerStartReason::Tool, Some(first_token)).await },
            );
        let host = context.host.clone();
        let second_token = second.clone();
        let wait_two =
            tokio::spawn(
                async move { host.ensure_running("ben", BotComputerStartReason::Tool, Some(second_token)).await },
            );
        tokio::time::sleep(Duration::from_millis(60)).await;
        first.cancel();
        second.cancel();
        for outcome in [wait_one.await.unwrap(), wait_two.await.unwrap()] {
            assert_eq!(outcome.unwrap_err().code, BotComputerErrorCode::Cancelled);
        }
        for _ in 0..100 {
            if run_state(&context.host, "ben").await == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(run_state(&context.host, "ben").await, BotComputerRunState::Stopped);
        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!context.vm_running(&bot_computer_vm_name("ben").unwrap()), "nobody wanted it, so it never started");
    })
    .await;
}

/// ts: a caller that arrives while an abandoned start is still winding down gets a start of its own
#[tokio::test]
async fn a_caller_that_arrives_while_an_abandoned_start_is_still_winding_down_gets_a_start_of_its_own() {
    let (released, _released_rx) = watch::channel(true);
    let probe = Arc::new(GateProbe { released: released.clone() });
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        // The person's Computer tab starts Ada's computer; the memory check is slow.
        let _ = released.send_replace(false);
        let viewer = CancelToken::new();
        let viewer_token = viewer.clone();
        let host = context.host.clone();
        let from_viewer = tokio::spawn(async move {
            host.ensure_running("ada", BotComputerStartReason::Viewer, Some(viewer_token)).await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The tab closes, and Ada's tool call asks for the computer while that start is still ending.
        viewer.cancel();
        let host = context.host.clone();
        let from_tool = tokio::spawn(async move { start(&host, "ada").await });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = released.send_replace(true);
        assert!(from_viewer.await.unwrap().is_err());
        let connection = from_tool.await.unwrap().unwrap();
        assert_eq!(connection.vm_name, bot_computer_vm_name("ada").unwrap());
        assert!(context.vm_running(&bot_computer_vm_name("ada").unwrap()));
    })
    .await;
}

/// Rust regression: a call that arrives while its computer is stopping boots it again once it has
/// stopped. It used to be handed the connection of the VM that was going away.
#[tokio::test]
async fn a_call_during_a_stop_waits_for_it_and_then_starts_the_computer_again() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        context.config().stop_delay_ms = 300;
        let stopping = context.host.clone();
        let stop = tokio::spawn(async move { stopping.stop("ada", BotComputerStopReason::Pause).await });
        let stops_before = call_op(&context.cli_calls(), "stop").len();
        wait_until("the stop to reach Lume", || call_op(&context.cli_calls(), "stop").len() > stops_before).await;
        let runs_before = call_op(&context.cli_calls(), "run").len();
        let connection = start(&context.host, "ada").await.unwrap();
        stop.await.unwrap().unwrap();
        assert_eq!(call_op(&context.cli_calls(), "run").len(), runs_before + 1, "it booted again");
        assert!(context.vm_running(&connection.vm_name), "the connection is to a computer that runs");
        context.config().stop_delay_ms = 0;
    })
    .await;
}

/// Rust regression: starts that race for the last place take it one at a time, so Aiden never asks
/// macOS for more VMs than it allows. Lume refuses a VM over the limit, which fails its call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_racing_for_the_last_place_never_exceed_the_running_limit() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        for bot in ["ada", "ben", "cyd"] {
            context.host.give(bot).await.unwrap();
        }
        context.config().limit = 2;
        start(&context.host, "ada").await.unwrap();
        let start = |bot: &'static str| {
            let host = context.host.clone();
            tokio::spawn(async move { host.ensure_running(bot, BotComputerStartReason::Tool, None).await })
        };
        let (mut ben, mut cyd) = (start("ben"), start("cyd"));
        let (winner, waiting) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::select! {
                started = &mut ben => { started.unwrap().unwrap(); ("ben", cyd) }
                started = &mut cyd => { started.unwrap().unwrap(); ("cyd", ben) }
            }
        })
        .await
        .expect("one of them gets the last place");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "the other waits its turn");
        context.host.stop(winner, BotComputerStopReason::Pause).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), waiting).await.expect("the place is handed on").unwrap().unwrap();
        assert!(!context.vm_running(&bot_computer_vm_name(winner).unwrap()));
    })
    .await;
}

/// main: Linux mode scales maxRunning up to 4 with host free memory and enforces the 2 GB minimum floor
#[tokio::test]
async fn this_macs_free_memory_sets_how_many_computers_may_run() {
    let free = Arc::new(AtomicU64::new(64 * GIB));
    let reading = Arc::clone(&free);
    let probe = FnProbe { mem: Arc::new(move || reading.load(Ordering::SeqCst)), ..FnProbe::plenty() };
    with_host(Overrides { resources: Some(Arc::new(probe)), ..Default::default() }, |context| async move {
        set_up(&context).await;
        let host = &context.host;
        let at_most = |max_running: u8| {
            let patch = BotComputersSettingsPatch { max_running: Some(max_running), ..Default::default() };
            host.update_settings(patch)
        };
        let limit = || async { host.status().await.unwrap().requirements.max_running_limit };
        assert_eq!(limit().await, 4);
        assert_eq!(at_most(4).await.unwrap().max_running, 4);
        let bots = ["ada", "ben", "cyd", "dan"];
        for bot_id in bots {
            host.give(bot_id).await.unwrap();
            start(host, bot_id).await.unwrap();
        }
        for bot_id in bots {
            assert_eq!(run_state(host, bot_id).await, BotComputerRunState::Running);
        }
        for bot_id in bots {
            host.stop(bot_id, BotComputerStopReason::Person).await.unwrap();
        }

        free.store(10 * GIB, Ordering::SeqCst);
        assert_eq!(limit().await, 2);
        assert!(at_most(3).await.unwrap_err().message.contains("At most 2"));

        // Less than a computer is given, but enough for one to run.
        free.store(3 * GIB, Ordering::SeqCst);
        assert_eq!(limit().await, 1);
        start(host, "ada").await.unwrap();
        host.stop("ada", BotComputerStopReason::Person).await.unwrap();

        free.store(GIB, Ordering::SeqCst);
        assert_code(start(host, "ada").await, BotComputerErrorCode::LowMemory);
    })
    .await;
}
