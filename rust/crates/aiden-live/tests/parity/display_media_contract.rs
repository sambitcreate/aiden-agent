//! port-of: main/services/gemini-live/display-media-contract.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_live::gemini_live::display_media_contract::{
    BindDisplayMediaEvent, DisplayDocumentOwner, DisplayMediaContents, DisplayMediaFrame, DisplayMediaGuardSession,
    DisplayMediaRequest, DisplayMediaRequestHandler, DisplayMediaRequestHandlerOpts, DisplayPermissionDetails,
    DisplaySourceChoice, DisplayStreams, GEMINI_LIVE_SYSTEM_PICKER_OPTIONS, GeminiLiveDisplayMediaBinding,
    PermissionCheckHandler, PermissionRequestHandler, bind_gemini_live_display_media_document,
    install_gemini_live_display_media_guards,
};
use tokio::sync::oneshot;

struct FakeFrame {
    process_id: u32,
    routing_id: u32,
    frame_token: String,
    url: String,
    destroyed: AtomicBool,
    detached: AtomicBool,
}

impl FakeFrame {
    fn new(process_id: u32, routing_id: u32, frame_token: &str, url: &str) -> Arc<Self> {
        Arc::new(Self {
            process_id,
            routing_id,
            frame_token: frame_token.to_owned(),
            url: url.to_owned(),
            destroyed: AtomicBool::new(false),
            detached: AtomicBool::new(false),
        })
    }
}

impl DisplayMediaFrame for FakeFrame {
    fn process_id(&self) -> u32 {
        self.process_id
    }
    fn routing_id(&self) -> u32 {
        self.routing_id
    }
    fn frame_token(&self) -> String {
        self.frame_token.clone()
    }
    fn url(&self) -> String {
        self.url.clone()
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn is_detached(&self) -> bool {
        self.detached.load(Ordering::SeqCst)
    }
    fn is_main_frame(&self) -> bool {
        true
    }
}

struct FakeWebContents {
    destroyed: AtomicBool,
    main_frame: Mutex<Arc<dyn DisplayMediaFrame>>,
}

impl FakeWebContents {
    fn new(main_frame: Arc<dyn DisplayMediaFrame>) -> Arc<Self> {
        Arc::new(Self { destroyed: AtomicBool::new(false), main_frame: Mutex::new(main_frame) })
    }

    fn set_main_frame(&self, frame: Arc<dyn DisplayMediaFrame>) {
        *self.main_frame.lock().unwrap() = frame;
    }
}

impl DisplayMediaContents for FakeWebContents {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn main_frame(&self) -> Arc<dyn DisplayMediaFrame> {
        Arc::clone(&self.main_frame.lock().unwrap())
    }
}

struct FakeOwner {
    document_id: String,
    destroyed: AtomicBool,
}

impl FakeOwner {
    fn for_frame(frame: &FakeFrame) -> Arc<Self> {
        Arc::new(Self {
            document_id: format!("{}:{}:{}", frame.process_id, frame.routing_id, frame.frame_token),
            destroyed: AtomicBool::new(false),
        })
    }

    fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

impl DisplayDocumentOwner for FakeOwner {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn document_id(&self) -> String {
        self.document_id.clone()
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

fn display_request(frame: Arc<dyn DisplayMediaFrame>) -> DisplayMediaRequest {
    DisplayMediaRequest {
        frame: Some(frame),
        security_origin: "https://127.0.0.1:4143".to_owned(),
        video_requested: true,
        audio_requested: false,
        user_gesture: true,
    }
}

#[derive(Default)]
struct FakeSession {
    checks: AtomicUsize,
    requests: AtomicUsize,
    displays: AtomicUsize,
    check: Mutex<Option<PermissionCheckHandler>>,
    request: Mutex<Option<PermissionRequestHandler>>,
    display: Mutex<Option<DisplayMediaRequestHandler>>,
    opts: Mutex<Option<DisplayMediaRequestHandlerOpts>>,
}

impl DisplayMediaGuardSession for FakeSession {
    fn set_permission_check_handler(&self, handler: Option<PermissionCheckHandler>) {
        self.checks.fetch_add(1, Ordering::SeqCst);
        *self.check.lock().unwrap() = handler;
    }
    fn set_permission_request_handler(&self, handler: Option<PermissionRequestHandler>) {
        self.requests.fetch_add(1, Ordering::SeqCst);
        *self.request.lock().unwrap() = handler;
    }
    fn set_display_media_request_handler(
        &self,
        handler: Option<DisplayMediaRequestHandler>,
        opts: Option<DisplayMediaRequestHandlerOpts>,
    ) {
        self.displays.fetch_add(1, Ordering::SeqCst);
        *self.display.lock().unwrap() = handler;
        *self.opts.lock().unwrap() = opts;
    }
}

/// ts: Electron 43 system picker option is explicitly enabled for its available macOS path
#[test]
fn electron_43_system_picker_option_is_explicitly_enabled_for_its_available_macos_path() {
    assert_eq!(GEMINI_LIVE_SYSTEM_PICKER_OPTIONS, DisplayMediaRequestHandlerOpts { use_system_picker: true });
}

/// ts: binds both custom-picker and system-picker permission admission to one exact document
#[test]
fn binds_both_custom_picker_and_system_picker_permission_admission_to_one_exact_document() {
    let frame = FakeFrame::new(10, 20, "document-one", "https://127.0.0.1:4143/main-window.html");
    let sender: Arc<dyn DisplayMediaContents> = FakeWebContents::new(frame.clone());
    let owner = FakeOwner::for_frame(&frame);
    let binding = bind_gemini_live_display_media_document(
        &BindDisplayMediaEvent { owner, sender: Arc::clone(&sender), frame: frame.clone() },
        None,
    )
    .unwrap();

    assert!(binding.allows_display_request(&display_request(frame.clone())));
    assert!(binding.allows_permission_request(
        &sender,
        "display-capture",
        &DisplayPermissionDetails { is_main_frame: true, requesting_url: frame.url.clone(), ..Default::default() }
    ));
    assert_eq!(binding.document_id, "10:20:document-one");

    assert!(
        !binding.allows_display_request(&DisplayMediaRequest { user_gesture: false, ..display_request(frame.clone()) })
    );
    assert!(
        !binding
            .allows_display_request(&DisplayMediaRequest { audio_requested: true, ..display_request(frame.clone()) })
    );
    assert!(binding.allows_permission_request(
        &sender,
        "media",
        &DisplayPermissionDetails {
            is_main_frame: true,
            requesting_url: frame.url.clone(),
            media_type: Some("audio".to_owned()),
            media_types: None,
        }
    ));
    assert!(!binding.allows_permission_request(
        &sender,
        "media",
        &DisplayPermissionDetails {
            is_main_frame: true,
            requesting_url: frame.url.clone(),
            media_type: Some("video".to_owned()),
            media_types: None,
        }
    ));
    assert!(!binding.allows_permission_request(
        &sender,
        "display-capture",
        &DisplayPermissionDetails { is_main_frame: false, requesting_url: frame.url.clone(), ..Default::default() }
    ));
}

/// ts: session guards gate display-capture only and install exactly once
#[test]
fn session_guards_gate_display_capture_only_and_install_exactly_once() {
    let session = Arc::new(FakeSession::default());
    let dyn_session: Arc<dyn DisplayMediaGuardSession> = session.clone();
    let frame = FakeFrame::new(10, 20, "document-one", "file:///Aiden/main-window.html");
    let sender: Arc<dyn DisplayMediaContents> = FakeWebContents::new(frame.clone());
    let bindings = Arc::new(Mutex::new(Vec::<GeminiLiveDisplayMediaBinding>::new()));
    let b1 = Arc::clone(&bindings);
    let b2 = Arc::clone(&bindings);

    let dispose = install_gemini_live_display_media_guards(
        Arc::clone(&dyn_session),
        Arc::new(move || b1.lock().unwrap().clone()),
        None,
    );
    let dispose2 = install_gemini_live_display_media_guards(
        Arc::clone(&dyn_session),
        Arc::new(move || b2.lock().unwrap().clone()),
        None,
    );
    assert!(Arc::ptr_eq(&dispose, &dispose2));
    assert_eq!(session.checks.load(Ordering::SeqCst), 1);
    assert_eq!(session.requests.load(Ordering::SeqCst), 1);
    assert_eq!(session.displays.load(Ordering::SeqCst), 1);
    assert_eq!(*session.opts.lock().unwrap(), Some(DisplayMediaRequestHandlerOpts { use_system_picker: true }));

    let details =
        DisplayPermissionDetails { is_main_frame: true, requesting_url: frame.url.clone(), ..Default::default() };
    let audio_check = DisplayPermissionDetails { media_type: Some("audio".to_owned()), ..details.clone() };
    let video_check = DisplayPermissionDetails { media_type: Some("video".to_owned()), ..details.clone() };
    let audio_req = DisplayPermissionDetails { media_types: Some(vec!["audio".to_owned()]), ..details.clone() };
    let video_req = DisplayPermissionDetails { media_types: Some(vec!["video".to_owned()]), ..details.clone() };

    let check = session.check.lock().unwrap().clone().unwrap();
    let request = session.request.lock().unwrap().clone().unwrap();
    let display = session.display.lock().unwrap().clone().unwrap();

    assert!(!check(Some(&sender), "display-capture", "file:///Aiden/", &details));
    let granted = Arc::new(Mutex::new(None::<bool>));
    let g = Arc::clone(&granted);
    request(
        &sender,
        "display-capture",
        &(Arc::new(move |next| *g.lock().unwrap() = Some(next)) as Arc<dyn Fn(bool) + Send + Sync>),
        &details,
    );
    assert_eq!(*granted.lock().unwrap(), Some(false));

    let owner = FakeOwner::for_frame(&frame);
    bindings.lock().unwrap().push(
        bind_gemini_live_display_media_document(
            &BindDisplayMediaEvent { owner, sender: Arc::clone(&sender), frame: frame.clone() },
            None,
        )
        .unwrap(),
    );
    assert!(check(Some(&sender), "display-capture", "file:///Aiden/", &details));
    assert!(check(Some(&sender), "media", "file:///Aiden/", &audio_check));

    let ask_req = |perm: &str, d: &DisplayPermissionDetails| -> bool {
        let g = Arc::new(Mutex::new(None::<bool>));
        let g2 = Arc::clone(&g);
        request(
            &sender,
            perm,
            &(Arc::new(move |next| *g2.lock().unwrap() = Some(next)) as Arc<dyn Fn(bool) + Send + Sync>),
            d,
        );
        g.lock().unwrap().unwrap()
    };
    assert!(ask_req("media", &audio_req));
    assert!(!check(Some(&sender), "media", "file:///Aiden/", &video_check));
    assert!(!ask_req("media", &video_req));
    assert!(ask_req("media", &DisplayPermissionDetails { media_types: Some(vec![]), ..details.clone() }));
    assert!(!ask_req(
        "media",
        &DisplayPermissionDetails {
            media_types: Some(vec!["audio".to_owned(), "video".to_owned()]),
            ..details.clone()
        }
    ));
    assert!(!check(Some(&sender), "notifications", "file:///Aiden/", &details));
    assert!(!check(None, "media", "file:///Aiden/", &details));

    let streams = Arc::new(Mutex::new(Vec::<DisplayStreams>::new()));
    let s = Arc::clone(&streams);
    display(
        &display_request(frame.clone()),
        &(Arc::new(move |next| s.lock().unwrap().push(next)) as Arc<dyn Fn(DisplayStreams) + Send + Sync>),
    );
    assert_eq!(*streams.lock().unwrap(), vec![DisplayStreams::default()]);

    bindings.lock().unwrap().pop();
    assert!(!check(Some(&sender), "display-capture", "file:///Aiden/", &details));
    dispose();
    assert!(session.check.lock().unwrap().is_none());
    assert!(session.request.lock().unwrap().is_none());
    assert!(session.display.lock().unwrap().is_none());
}

/// ts: with a source resolver (Linux) only a still-bound document's request gets a source
#[tokio::test]
async fn with_a_source_resolver_linux_only_a_still_bound_documents_request_gets_a_source() {
    let session = Arc::new(FakeSession::default());
    let dyn_session: Arc<dyn DisplayMediaGuardSession> = session.clone();
    let frame = FakeFrame::new(10, 20, "document-one", "file:///Aiden/main-window.html");
    let sender: Arc<dyn DisplayMediaContents> = FakeWebContents::new(frame.clone());
    let other = FakeFrame::new(11, 21, "document-two", "file:///Aiden/main-window.html");
    let bindings = Arc::new(Mutex::new(Vec::<GeminiLiveDisplayMediaBinding>::new()));
    let b = Arc::clone(&bindings);
    let chosen = DisplaySourceChoice { id: "window:9:0".to_owned(), name: "Editor".to_owned() };
    let chosen_clone = chosen.clone();
    let resolved = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let res_clone = Arc::clone(&resolved);
    let gate = Arc::new(Mutex::new(None::<oneshot::Sender<()>>));
    let gate_clone = Arc::clone(&gate);

    let dispose = install_gemini_live_display_media_guards(
        dyn_session,
        Arc::new(move || b.lock().unwrap().clone()),
        Some(Arc::new(move |binding| {
            res_clone.lock().unwrap().push(binding.source_id.clone());
            let (tx, rx) = oneshot::channel();
            *gate_clone.lock().unwrap() = Some(tx);
            let chosen = chosen_clone.clone();
            Box::pin(async move {
                let _ = rx.await;
                Some(chosen)
            })
        })),
    );
    let display = session.display.lock().unwrap().clone().unwrap();
    let ask = |f: Arc<dyn DisplayMediaFrame>| {
        let display = Arc::clone(&display);
        async move {
            let (tx, rx) = oneshot::channel();
            let tx = Arc::new(Mutex::new(Some(tx)));
            let cb: Arc<dyn Fn(DisplayStreams) + Send + Sync> = Arc::new(move |streams| {
                if let Some(tx) = tx.lock().unwrap().take() {
                    let _ = tx.send(streams);
                }
            });
            display(&display_request(f), &cb);
            rx.await.unwrap()
        }
    };

    assert_eq!(ask(frame.clone()).await, DisplayStreams::default());
    assert!(resolved.lock().unwrap().is_empty());

    let owner = FakeOwner::for_frame(&frame);
    let binding = bind_gemini_live_display_media_document(
        &BindDisplayMediaEvent { owner, sender: Arc::clone(&sender), frame: frame.clone() },
        Some("window:9:0".to_owned()),
    )
    .unwrap();
    assert_eq!(binding.source_id.as_deref(), Some("window:9:0"));
    bindings.lock().unwrap().push(binding);

    let pending = tokio::spawn(ask(frame.clone()));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    if let Some(tx) = gate.lock().unwrap().take() {
        let _ = tx.send(());
    }
    assert_eq!(pending.await.unwrap(), DisplayStreams { video: Some(chosen) });
    assert_eq!(*resolved.lock().unwrap(), vec![Some("window:9:0".to_owned())]);

    assert_eq!(ask(other.clone()).await, DisplayStreams::default());

    let pending2 = tokio::spawn(ask(frame.clone()));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    bindings.lock().unwrap().pop();
    if let Some(tx) = gate.lock().unwrap().take() {
        let _ = tx.send(());
    }
    assert_eq!(pending2.await.unwrap(), DisplayStreams::default());
    dispose();
}

/// ts: navigation, replacement frames, and unrelated WebContents fail closed
#[test]
fn navigation_replacement_frames_and_unrelated_webcontents_fail_closed() {
    let frame = FakeFrame::new(10, 20, "document-one", "file:///Aiden/main-window.html");
    let sender = FakeWebContents::new(frame.clone());
    let dyn_sender: Arc<dyn DisplayMediaContents> = sender.clone();
    let owner = FakeOwner::for_frame(&frame);
    let binding = bind_gemini_live_display_media_document(
        &BindDisplayMediaEvent { owner: owner.clone(), sender: Arc::clone(&dyn_sender), frame: frame.clone() },
        None,
    )
    .unwrap();
    let replacement = FakeFrame::new(10, 21, "document-two", "file:///Aiden/main-window.html");
    let unrelated: Arc<dyn DisplayMediaContents> = FakeWebContents::new(replacement.clone());

    assert!(!binding.allows_display_request(&display_request(replacement.clone())));
    sender.set_main_frame(replacement.clone());
    assert!(!binding.allows_permission_request(
        &dyn_sender,
        "display-capture",
        &DisplayPermissionDetails {
            is_main_frame: true,
            requesting_url: replacement.url.clone(),
            ..Default::default()
        }
    ));
    assert!(!binding.allows_permission_request(
        &unrelated,
        "display-capture",
        &DisplayPermissionDetails { is_main_frame: true, requesting_url: frame.url.clone(), ..Default::default() }
    ));

    owner.invalidate();
    assert!(binding.owner.is_destroyed());
    assert!(!binding.allows_display_request(&display_request(frame.clone())));
    assert!(!binding.allows_permission_request(
        &dyn_sender,
        "display-capture",
        &DisplayPermissionDetails { is_main_frame: true, requesting_url: frame.url.clone(), ..Default::default() }
    ));
}
