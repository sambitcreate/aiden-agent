//! port-of: main/services/bot-computers/host.test.ts
//! Bots on one computer take turns, in the order they asked, and a person who takes it over stops
//! them all.

use super::*;
use aiden_bot_computers::control::ControlRunError;
use aiden_bot_computers::host::BotComputerLease;
use tokio::task::JoinHandle;

type Turn = JoinHandle<Result<BotComputerLease, BotComputerError>>;

/// Asks for a turn, and returns once the Bot is in line for the shared computer.
async fn line_up(context: &Harness, bot_id: &'static str, cancel: Option<CancelToken>) -> Turn {
    let host = context.host.clone();
    let waiting = tokio::spawn(async move { host.acquire_lease(bot_id, cancel.as_ref(), None).await });
    for _ in 0..500 {
        if shared_vm(context).await.queued_bot_ids.iter().any(|id| id == bot_id) {
            return waiting;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{bot_id} never got in line");
}

async fn shared_vm(context: &Harness) -> BotComputerVmStatus {
    vm_status(&context.host, BOT_COMPUTER_SHARED_ID).await.unwrap()
}

async fn take_turn(host: &BotComputerHostService, bot_id: &str) -> BotComputerLease {
    match host.acquire_lease(bot_id, None, None).await {
        Ok(lease) => lease,
        Err(failed) => panic!("{bot_id} got no turn: {}", failed.message),
    }
}

/// main: shared VM FIFO queue serializes Bots in order, exposes live queue status, and dequeues cleanly on AbortSignal
#[tokio::test]
async fn bots_on_a_shared_computer_take_turns_in_the_order_they_asked() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        for bot_id in ["ada", "ben", "cyd", "dan"] {
            context.host.give(bot_id).await.unwrap();
        }
        let adas = take_turn(&context.host, "ada").await;
        let ada = context.host.computer("ada").await.unwrap();
        assert_eq!((ada.active_bot_id.as_deref(), ada.queue_position), (Some("ada"), None));

        let (gave_up, heard) = (CancelToken::new(), Arc::new(Mutex::new(Vec::new())));
        let ben = tokio::spawn({
            let (host, gave_up, heard) = (context.host.clone(), gave_up.clone(), Arc::clone(&heard));
            async move {
                let progress = Arc::new(move |text: &str| heard.lock().unwrap().push(text.to_owned()));
                host.acquire_lease("ben", Some(&gave_up), Some(progress)).await
            }
        });
        wait_until("Ben to be told he waits", || !heard.lock().unwrap().is_empty()).await;
        assert!(heard.lock().unwrap()[0].contains("Waiting for Ada"), "{heard:?}");
        let cyd = line_up(&context, "cyd", None).await;
        let vm = shared_vm(&context).await;
        assert_eq!(vm.active_bot_id.as_deref(), Some("ada"));
        assert_eq!(vm.queued_bot_ids, ["ben", "cyd"]);
        assert_eq!(context.host.computer("ben").await.unwrap().queue_position, Some(1));
        assert_eq!(context.host.computer("cyd").await.unwrap().queue_position, Some(2));

        // Ben stops waiting, so Cyd moves up.
        gave_up.cancel();
        assert_code(ben.await.unwrap(), BotComputerErrorCode::Cancelled);
        assert_eq!(shared_vm(&context).await.queued_bot_ids, ["cyd"]);
        assert_eq!(context.host.computer("cyd").await.unwrap().queue_position, Some(1));

        let dan = line_up(&context, "dan", None).await;
        drop(adas);
        let cyds = cyd.await.unwrap().expect("Cyd is next");
        assert!(!dan.is_finished());
        let vm = shared_vm(&context).await;
        assert_eq!(vm.active_bot_id.as_deref(), Some("cyd"));
        assert_eq!(vm.queued_bot_ids, ["dan"]);
        drop(cyds);
        let dans = dan.await.unwrap().expect("then Dan");
        assert_eq!(shared_vm(&context).await.active_bot_id.as_deref(), Some("dan"));
        drop(dans);
        let vm = shared_vm(&context).await;
        assert_eq!(vm.active_bot_id, None);
        assert!(vm.queued_bot_ids.is_empty());
    })
    .await;
}

/// main: human Take over and Give back on a shared VM block and notify every assigned Bot together
#[tokio::test]
async fn taking_over_a_shared_computer_stops_every_bot_on_it_and_giving_it_back_frees_them_all() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let control = context.host.control();
        let notified = Arc::new(Mutex::new(Vec::new()));
        let unsubscribe = control.on_change({
            let notified = Arc::clone(&notified);
            move |bot_id: &str| notified.lock().unwrap().push(bot_id.to_owned())
        });

        // Ben is halfway through an action when the person takes over from Ada's sign-in card.
        let (stopped, control_ben) = (Arc::new(AtomicBool::new(false)), context.host.control());
        let acting = tokio::spawn({
            let stopped = Arc::clone(&stopped);
            async move {
                let act = |cancel: CancelToken| async move {
                    cancel.cancelled().await;
                    stopped.store(true, Ordering::SeqCst);
                    Err::<(), _>("cut off".to_owned())
                };
                control_ben.run("ben", None, act).await
            }
        });
        wait_until("Ben to act", || control.active_actions("ben") > 0).await;
        control.take_over("ada", BotComputerTakeOverSource::SignIn);
        assert!(matches!(acting.await.unwrap(), Err(ControlRunError::TakenOver(_))));
        assert!(stopped.load(Ordering::SeqCst));
        for bot_id in ["ada", "ben"] {
            assert_eq!(control.controller(bot_id), BotComputerController::Person);
            assert_eq!(context.host.computer(bot_id).await.unwrap().controller, BotComputerController::Person);
            assert!(notified.lock().unwrap().iter().any(|id| id == bot_id), "{bot_id} was told");
        }

        control.give_back("ada");
        for bot_id in ["ada", "ben"] {
            assert_eq!(control.controller(bot_id), BotComputerController::Bot);
        }
        unsubscribe();
    })
    .await;
}

/// main: active lease blocks resetComputer and unforced deleteComputer, while forced delete bumps leaseEpoch
#[tokio::test]
async fn a_computer_in_use_is_reset_or_deleted_only_once_the_person_confirms() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        let adas = take_turn(&context.host, "ada").await;
        assert_code(context.host.reset_computer(BOT_COMPUTER_SHARED_ID, false).await, BotComputerErrorCode::Busy);
        assert_code(delete_vm(&context.host, BOT_COMPUTER_SHARED_ID, false).await, BotComputerErrorCode::Busy);
        assert!(!adas.signal().ended(), "a refused change leaves the turn alone");

        delete_vm(&context.host, BOT_COMPUTER_SHARED_ID, true).await.unwrap();
        assert!(adas.signal().ended());

        // The shared computer is made again and Ben takes it. Ada's old turn ending changes nothing.
        context.host.give("ben").await.unwrap();
        let bens = take_turn(&context.host, "ben").await;
        drop(adas);
        assert_eq!(shared_vm(&context).await.active_bot_id.as_deref(), Some("ben"));
        assert!(!bens.signal().ended());
    })
    .await;
}

/// main: acquireLease waits for in-flight give/assignComputer, revokes active lease on reassignment, and force reset interrupts active lease
#[tokio::test]
async fn a_turn_waits_for_give_ends_when_its_bot_moves_and_ends_on_a_confirmed_reset() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        // Ada's first call comes while her computer is still being made.
        context.config().clone_delay_ms = 200;
        let clones = call_op(&context.calls(), "clone").len();
        let host = context.host.clone();
        let giving = tokio::spawn(async move { host.give("ada").await });
        wait_until("Give's copy", || call_op(&context.calls(), "clone").len() > clones).await;
        let adas = take_turn(&context.host, "ada").await;
        assert_eq!(giving.await.unwrap().unwrap().computer_id, BOT_COMPUTER_SHARED_ID);
        assert_eq!(shared_vm(&context).await.active_bot_id.as_deref(), Some("ada"));
        assert!(!adas.signal().ended());
        context.config().clone_delay_ms = 0;

        // Ada moves to a computer of her own, so Ben is next on the shared one.
        context.host.give("ben").await.unwrap();
        let ben = line_up(&context, "ben", None).await;
        let moved = context.host.assign_computer("ada", new_computer("Ada Box")).await.unwrap();
        assert_eq!(moved.computer_name, "Ada Box");
        assert!(adas.signal().ended(), "Ada's turn ended when she moved");
        let bens = ben.await.unwrap().expect("Ben's turn");
        assert_eq!(shared_vm(&context).await.active_bot_id.as_deref(), Some("ben"));

        let reset = context.host.reset_computer(BOT_COMPUTER_SHARED_ID, true).await.unwrap();
        assert_eq!(reset.id, BOT_COMPUTER_SHARED_ID);
        assert!(bens.signal().ended());
        assert_eq!(shared_vm(&context).await.active_bot_id, None);
    })
    .await;
}

/// main: acquireLease and ensureRunning re-read assignment after async drift instead of queuing or starting the old VM
#[tokio::test]
async fn a_bot_moved_while_it_asks_gets_a_turn_and_a_start_on_its_new_computer() {
    with_host(Overrides::default(), |context| async move {
        set_up_shared(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.give("ben").await.unwrap();
        let own = context.host.create_computer(Some("Ben Private")).await.unwrap();

        // Ben finds Ada on the shared computer, and is moved while Aiden looks up her name.
        let adas = take_turn(&context.host, "ada").await;
        let (host, bens_own, moved) = (context.host.clone(), own.id.clone(), AtomicBool::new(false));
        context.on_name(move |bot_id| {
            let now = bot_id == "ada" && !moved.swap(true, Ordering::SeqCst);
            let (host, bens_own) = (host.clone(), bens_own.clone());
            Box::pin(async move {
                if now {
                    host.assign_computer("ben", existing_computer(&bens_own)).await.unwrap();
                }
            })
        });
        let bens = take_turn(&context.host, "ben").await;
        assert!(shared_vm(&context).await.queued_bot_ids.is_empty(), "Ben isn't in line for the old computer");
        assert_eq!(vm_status(&context.host, &own.id).await.unwrap().active_bot_id.as_deref(), Some("ben"));
        drop((bens, adas));

        // Ben waits for the shared computer to finish stopping, and is moved meanwhile.
        context.host.assign_computer("ben", BotComputerAssignTarget::Shared).await.unwrap();
        start(&context.host, "ada").await.unwrap();
        context.config().stop_delay_ms = 300;
        let stops = call_op(&context.calls(), "stop").len();
        let host = context.host.clone();
        let stopping = tokio::spawn(async move { host.stop("ada", BotComputerStopReason::Person).await });
        wait_until("the stop to reach Lume", || call_op(&context.calls(), "stop").len() > stops).await;
        let host = context.host.clone();
        let starting = tokio::spawn(async move { start(&host, "ben").await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        context.host.assign_computer("ben", existing_computer(&own.id)).await.unwrap();
        stopping.await.unwrap().unwrap();
        assert_eq!(starting.await.unwrap().unwrap().vm_name, own.vm_name);
        assert!(!context.vm_running(BOT_COMPUTER_SHARED_VM));
    })
    .await;
}
