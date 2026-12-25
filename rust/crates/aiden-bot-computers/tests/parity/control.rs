//! port-of: main/services/bot-computers/control.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::control::{BotComputerControlRegistry, ControlRunError};
use aiden_bot_computers::sessions::{
    BotComputerActivity, BotComputerScreenFactory, BotComputerSessionsRegistry, SessionsHostPort,
};
use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint, CaptureOptions,
    KeyEvent, PointerEvent,
};
use async_trait::async_trait;

/// ts: Take over aborts the Bot's in-flight action and refuses new ones until Give back
#[tokio::test]
async fn take_over_aborts_the_bot_s_in_flight_action_and_refuses_new_ones_until_give_back() {
    let control = BotComputerControlRegistry::new();
    let changes = Arc::new(Mutex::new(Vec::<String>::new()));
    let changes_cb = Arc::clone(&changes);
    let ctrl_cb = control.clone();
    let _unsub = control.on_change(move |bot_id| {
        let who = match ctrl_cb.controller(bot_id) {
            BotComputerController::Bot => "bot",
            BotComputerController::Person => "person",
        };
        changes_cb.lock().unwrap().push(format!("{bot_id}:{who}"));
    });

    let ctrl_bg = control.clone();
    let inflight = tokio::spawn(async move {
        ctrl_bg
            .run("ada", None, |cancel| async move {
                cancel.cancelled().await;
                Err::<(), String>("aborted".to_owned())
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    assert!(matches!(inflight.await.unwrap(), Err(ControlRunError::TakenOver(_))));
    assert!(matches!(
        control.run("ada", None, |_| async { Ok::<_, String>("capture") }).await,
        Err(ControlRunError::TakenOver(_))
    ));
    assert_eq!(control.controller("ada"), BotComputerController::Person);
    assert_eq!(control.controller("ben"), BotComputerController::Bot);
    assert_eq!(control.run("ben", None, |_| async { Ok::<_, String>("ok") }).await.unwrap(), "ok");

    let resumed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let resumed_bg = Arc::clone(&resumed);
    let ctrl_wait = control.clone();
    let waiting = tokio::spawn(async move {
        ctrl_wait.wait_for_bot("ada", None).await.unwrap();
        resumed_bg.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(!resumed.load(Ordering::SeqCst));
    control.give_back("ada");
    waiting.await.unwrap();
    assert!(resumed.load(Ordering::SeqCst));
    assert_eq!(control.run("ada", None, |_| async { Ok::<_, String>("after") }).await.unwrap(), "after");
    assert_eq!(*changes.lock().unwrap(), vec!["ada:person", "ada:bot"]);
}

/// ts: the caller's own cancellation is not mistaken for Take over
#[tokio::test]
async fn the_caller_s_own_cancellation_is_not_mistaken_for_take_over() {
    let control = BotComputerControlRegistry::new();
    let caller_cancel = CancelToken::new();
    let ctrl_bg = control.clone();
    let c_clone = caller_cancel.clone();
    let pending = tokio::spawn(async move {
        ctrl_bg
            .run("ada", Some(c_clone), |cancel| async move {
                cancel.cancelled().await;
                Err::<(), String>("aborted".to_owned())
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    caller_cancel.cancel();
    let res = pending.await.unwrap();
    assert!(!matches!(res, Err(ControlRunError::TakenOver(_))));

    let wait_cancel = CancelToken::new();
    control.take_over("ada", BotComputerTakeOverSource::SignIn);
    let wc_bg = wait_cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        wc_bg.cancel();
    });
    let err = control.wait_for_bot("ada", Some(wait_cancel)).await.unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::Cancelled);
    assert_eq!(control.active_actions("ada"), 0);
}

struct FakeHostState {
    running: bool,
    port: u16,
    starts: usize,
    listeners: Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>,
}

struct FakeHost {
    state: Arc<Mutex<FakeHostState>>,
}

impl FakeHost {
    fn new(running: bool, port: u16) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(FakeHostState { running, port, starts: 0, listeners: Vec::new() })),
        })
    }

    fn conn(&self) -> BotComputerConnection {
        let port = self.state.lock().unwrap().port;
        BotComputerConnection {
            vm_name: "aiden-bot-0123456789abcdef".to_owned(),
            ip: "192.168.64.7".to_owned(),
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port, password: "pw".to_owned() },
            ssh: BotComputerSshEndpoint { host: "192.168.64.7".to_owned(), user: "lume".to_owned() },
        }
    }

    fn emit_change(&self, bot_id: &str) {
        let listeners = self.state.lock().unwrap().listeners.clone();
        for cb in listeners {
            cb(Some(bot_id));
        }
    }
}

#[async_trait]
impl SessionsHostPort for FakeHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        {
            let mut st = self.state.lock().unwrap();
            st.starts += 1;
            st.running = true;
        }
        Ok(self.conn())
    }

    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        let running = self.state.lock().unwrap().running;
        running.then(|| self.conn())
    }

    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        let running = self.state.lock().unwrap().running;
        Some(BotComputerStatus {
            bot_id: bot_id.to_owned(),
            vm_name: "aiden-bot-0123456789abcdef".to_owned(),
            computer_id: "aiden-bot-0123456789abcdef".to_owned(),
            computer_name: "Dedicated computer".to_owned(),
            shared: false,
            state: if running { BotComputerRunState::Running } else { BotComputerRunState::Stopped },
            base_build: "20261123-2671".to_owned(),
            outdated: false,
            last_used_at: None,
            controller: BotComputerController::Bot,
            activity: None,
            active_bot_id: None,
            queue_position: None,
        })
    }

    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) {
        self.state.lock().unwrap().listeners.push(listener);
    }
}

struct FakeScreen {
    id: String,
    closed: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl BotComputerScreen for FakeScreen {
    async fn capture(&self, _options: CaptureOptions) -> Result<BotComputerCapture, String> {
        Ok(BotComputerCapture {
            image: Vec::new(),
            mime_type: "image/png".to_owned(),
            width: 1,
            height: 1,
            framebuffer_width: 1,
            framebuffer_height: 1,
        })
    }
    async fn pointer(&self, _event: PointerEvent) -> Result<(), String> {
        Ok(())
    }
    async fn key(&self, _event: KeyEvent) -> Result<(), String> {
        Ok(())
    }
    async fn close(&self) -> Result<(), String> {
        self.closed.lock().unwrap().push(self.id.clone());
        Ok(())
    }
}

struct CountingFactory {
    opened: Arc<AtomicUsize>,
    closed: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl BotComputerScreenFactory for CountingFactory {
    async fn open(
        &self,
        _connection: &BotComputerConnection,
        _cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let n = self.opened.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Arc::new(FakeScreen { id: format!("screen-{n}"), closed: Arc::clone(&self.closed) }))
    }
}

/// ts: without P9's screen factory the screen says so, naming the Bot, and starts nothing
#[tokio::test]
async fn without_p9_s_screen_factory_the_screen_says_so_naming_the_bot_and_starts_nothing() {
    let fake = FakeHost::new(false, 5900);
    let sessions = BotComputerSessionsRegistry::new(
        fake.clone(),
        BotComputerControlRegistry::new(),
        None,
        Some(Arc::new(|_| "Ada".to_owned())),
    );
    let err = sessions.screen("ada", None, BotComputerStartReason::Tool).await.err().unwrap();
    assert!(err.message.contains("Ada's computer screen isn't available in this build."));
    assert_eq!(fake.state.lock().unwrap().starts, 0);
}

/// ts: one screen is cached per run and dropped when the computer stops or restarts
#[tokio::test]
async fn one_screen_is_cached_per_run_and_dropped_when_the_computer_stops_or_restarts() {
    let fake = FakeHost::new(false, 5900);
    let opened = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(Mutex::new(Vec::new()));
    let sessions = BotComputerSessionsRegistry::new(fake.clone(), BotComputerControlRegistry::new(), None, None);
    sessions.set_screen_factory(Arc::new(CountingFactory { opened: Arc::clone(&opened), closed: Arc::clone(&closed) }));

    let first = sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
    let second = sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(opened.load(Ordering::SeqCst), 1);

    fake.state.lock().unwrap().port = 5901;
    let _third = sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(*closed.lock().unwrap(), vec!["screen-1"]);

    fake.state.lock().unwrap().running = false;
    fake.emit_change("ada");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(*closed.lock().unwrap(), vec!["screen-1", "screen-2"]);
}

/// ts: a caller leaving a shared screen open cancels only its own wait; the open ends when every caller has left
#[tokio::test]
async fn a_caller_leaving_a_shared_screen_open_cancels_only_its_own_wait_the_open_ends_when_every_caller_has_left() {
    struct GatedFactory {
        opens: Arc<Mutex<Vec<(CancelToken, tokio::sync::oneshot::Sender<()>)>>>,
        closed: Arc<Mutex<Vec<String>>>,
    }
    #[async_trait]
    impl BotComputerScreenFactory for GatedFactory {
        async fn open(
            &self,
            _connection: &BotComputerConnection,
            cancel: CancelToken,
        ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let id = {
                let mut list = self.opens.lock().unwrap();
                let id = format!("screen-{}", list.len() + 1);
                list.push((cancel.clone(), tx));
                id
            };
            tokio::select! {
                _ = rx => Ok(Arc::new(FakeScreen { id, closed: Arc::clone(&self.closed) })),
                () = cancel.cancelled() => Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "open cancelled")),
            }
        }
    }

    let fake = FakeHost::new(true, 5900);
    let opens = Arc::new(Mutex::new(Vec::new()));
    let closed = Arc::new(Mutex::new(Vec::new()));
    let sessions = BotComputerSessionsRegistry::new(fake.clone(), BotComputerControlRegistry::new(), None, None);
    sessions.set_screen_factory(Arc::new(GatedFactory { opens: Arc::clone(&opens), closed: Arc::clone(&closed) }));

    let tab_cancel = CancelToken::new();
    let bot_cancel = CancelToken::new();
    let s1 = sessions.clone();
    let tc = tab_cancel.clone();
    let tab_wait = tokio::spawn(async move { s1.running_screen("ada", Some(tc)).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let s2 = sessions.clone();
    let bc = bot_cancel.clone();
    let bot_wait = tokio::spawn(async move { s2.screen("ada", Some(bc), BotComputerStartReason::Tool).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert_eq!(opens.lock().unwrap().len(), 1);

    tab_cancel.cancel();
    let tab_err =
        tokio::time::timeout(Duration::from_secs(2), tab_wait).await.expect("tab_wait").unwrap().err().unwrap();
    assert_eq!(tab_err.code, BotComputerErrorCode::Cancelled);
    assert!(!opens.lock().unwrap()[0].0.is_cancelled());

    let (_, tx0) = opens.lock().unwrap().remove(0);
    let _ = tx0.send(());
    let shared = tokio::time::timeout(Duration::from_secs(2), bot_wait).await.expect("bot_wait").unwrap().unwrap();
    assert!(Arc::ptr_eq(&shared, &sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap()));

    // Abandoned open is cancelled and not reused.
    fake.state.lock().unwrap().port = 5901;
    let only = CancelToken::new();
    let s3 = sessions.clone();
    let oc = only.clone();
    let abandoned = tokio::spawn(async move { s3.screen("ada", Some(oc), BotComputerStartReason::Tool).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    only.cancel();
    let err = tokio::time::timeout(Duration::from_secs(2), abandoned).await.expect("abandoned").unwrap().err().unwrap();
    assert_eq!(err.code, BotComputerErrorCode::Cancelled);
    assert!(opens.lock().unwrap()[0].0.is_cancelled());

    let s4 = sessions.clone();
    let next = tokio::spawn(async move { s4.screen("ada", None, BotComputerStartReason::Tool).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert_eq!(opens.lock().unwrap().len(), 2);
    let (_, tx2) = opens.lock().unwrap().pop().unwrap();
    let _ = tx2.send(());
    let _ = tokio::time::timeout(Duration::from_secs(2), next).await.expect("next").unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(*closed.lock().unwrap(), vec!["screen-1"]);
}

/// ts: the pointer registry keeps the last valid action point and activity reaches listeners
#[test]
fn the_pointer_registry_keeps_the_last_valid_action_point_and_activity_reaches_listeners() {
    let fake = FakeHost::new(true, 5900);
    let activity = BotComputerActivity::new();
    let heard = Arc::new(Mutex::new(Vec::<String>::new()));
    let heard_cb = Arc::clone(&heard);
    let act_cb = activity.clone();
    let _unsub = activity.on_change(move |bot_id| {
        heard_cb.lock().unwrap().push(format!("{bot_id}:{}", act_cb.get(bot_id).unwrap_or_default()));
    });
    let sessions = BotComputerSessionsRegistry::new(fake, BotComputerControlRegistry::new(), Some(activity), None);
    sessions.record_pointer("ada", BotComputerPointer { x: 10.0, y: 20.0, width: 1024.0, height: 768.0 });
    sessions.record_pointer("ada", BotComputerPointer { x: f64::NAN, y: 0.0, width: 1024.0, height: 768.0 });
    assert_eq!(
        sessions.last_pointer("ada"),
        Some(BotComputerPointer { x: 10.0, y: 20.0, width: 1024.0, height: 768.0 })
    );
    assert_eq!(sessions.last_pointer("ben"), None);
    sessions.set_activity("ada", Some("Ada is using Safari"));
    sessions.set_activity("ada", Some("Ada is using Safari"));
    sessions.set_activity("ada", None);
    assert_eq!(*heard.lock().unwrap(), vec!["ada:Ada is using Safari", "ada:"]);
}
