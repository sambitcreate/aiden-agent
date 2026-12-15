//! Ported from main/services/gemini-live/display-media-contract.test.ts (implementation: `main/services/gemini-live/display-media-contract.ts`)

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Electron 43 system picker option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMediaRequestHandlerOpts {
    /// Use the macOS system picker.
    pub use_system_picker: bool,
}

/// System picker options constant.
pub const GEMINI_LIVE_SYSTEM_PICKER_OPTIONS: DisplayMediaRequestHandlerOpts =
    DisplayMediaRequestHandlerOpts { use_system_picker: true };

/// A renderer frame.
pub trait DisplayMediaFrame: Send + Sync {
    /// Process id.
    fn process_id(&self) -> u32;
    /// Routing id.
    fn routing_id(&self) -> u32;
    /// Frame token.
    fn frame_token(&self) -> String;
    /// Requesting URL.
    fn url(&self) -> String;
    /// Destroyed.
    fn is_destroyed(&self) -> bool;
    /// Detached.
    fn is_detached(&self) -> bool;
    /// Main frame (parent null).
    fn is_main_frame(&self) -> bool;
}

/// Web contents seam.
pub trait DisplayMediaContents: Send + Sync {
    /// Destroyed.
    fn is_destroyed(&self) -> bool;
    /// Main frame.
    fn main_frame(&self) -> Arc<dyn DisplayMediaFrame>;
}

/// Renderer document owner seam.
pub trait DisplayDocumentOwner: Send + Sync {
    /// Destroyed/invalidated.
    fn is_destroyed(&self) -> bool;
    /// Document id (`processId:routingId:frameToken`).
    fn document_id(&self) -> String;
    /// Subscribes to invalidation; returns a remover.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// The Document-bound display permission details.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayPermissionDetails {
    /// Main frame.
    pub is_main_frame: bool,
    /// Requesting URL.
    pub requesting_url: String,
    /// Media type for checks.
    pub media_type: Option<String>,
    /// Media types for requests.
    pub media_types: Option<Vec<String>>,
}

/// A display-media request.
#[derive(Clone)]
pub struct DisplayMediaRequest {
    /// Requesting frame.
    pub frame: Option<Arc<dyn DisplayMediaFrame>>,
    /// Security origin.
    pub security_origin: String,
    /// Video requested.
    pub video_requested: bool,
    /// Audio requested.
    pub audio_requested: bool,
    /// User gesture.
    pub user_gesture: bool,
}

/// A source chosen by the resolver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplaySourceChoice {
    /// Source id.
    pub id: String,
    /// Source name.
    pub name: String,
}

/// Streams passed to Electron's display-media callback.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayStreams {
    /// Video source, when granted.
    pub video: Option<DisplaySourceChoice>,
}

fn same_frame(left: &Arc<dyn DisplayMediaFrame>, right: &Arc<dyn DisplayMediaFrame>) -> bool {
    left.process_id() == right.process_id()
        && left.routing_id() == right.routing_id()
        && left.frame_token() == right.frame_token()
}

fn live_frame(frame: &Arc<dyn DisplayMediaFrame>) -> bool {
    !frame.is_destroyed() && !frame.is_detached() && frame.is_main_frame()
}

static NEXT_BINDING: AtomicU64 = AtomicU64::new(0);

/// A bound renderer document admissible for display capture.
#[derive(Clone)]
pub struct GeminiLiveDisplayMediaBinding {
    /// Binding token.
    pub binding_id: String,
    /// Renderer document id.
    pub document_id: String,
    /// Owner.
    pub owner: Arc<dyn DisplayDocumentOwner>,
    /// Requesting sender.
    pub sender: Arc<dyn DisplayMediaContents>,
    /// Exact requesting frame.
    pub frame: Arc<dyn DisplayMediaFrame>,
    /// Requesting URL.
    pub requesting_url: String,
    /// Chosen source id, or None for system/portal picker.
    pub source_id: Option<String>,
}

/// The event fields needed to bind the active document.
pub struct BindDisplayMediaEvent {
    /// Owner.
    pub owner: Arc<dyn DisplayDocumentOwner>,
    /// Sender.
    pub sender: Arc<dyn DisplayMediaContents>,
    /// Sender frame.
    pub frame: Arc<dyn DisplayMediaFrame>,
}

impl GeminiLiveDisplayMediaBinding {
    fn current(&self) -> bool {
        !self.owner.is_destroyed()
            && !self.sender.is_destroyed()
            && live_frame(&self.frame)
            && same_frame(&self.sender.main_frame(), &self.frame)
    }

    /// Whether a display request is admitted.
    pub fn allows_display_request(&self, request: &DisplayMediaRequest) -> bool {
        self.current()
            && request.user_gesture
            && request.video_requested
            && !request.audio_requested
            && request.frame.as_ref().is_some_and(live_frame)
            && request.frame.as_ref().is_some_and(|frame| same_frame(frame, &self.frame))
    }

    /// Whether a display/microphone permission request is admitted.
    pub fn allows_permission_request(
        &self,
        web_contents: &Arc<dyn DisplayMediaContents>,
        permission: &str,
        details: &DisplayPermissionDetails,
    ) -> bool {
        let audio_only = details.media_type.as_deref() == Some("audio")
            || (details.media_types.as_ref().is_some_and(|types| types.len() == 1)
                && details.media_types.as_ref().is_some_and(|types| types[0] == "audio"));
        let display_only = permission == "media" && details.media_types.as_ref().is_some_and(Vec::is_empty);
        self.current()
            && Arc::ptr_eq(web_contents, &self.sender)
            && (permission == "display-capture" || (permission == "media" && (audio_only || display_only)))
            && details.is_main_frame
            && details.requesting_url == self.requesting_url
    }
}

/// Captures the exact renderer document that initiated Live setup.
pub fn bind_gemini_live_display_media_document(
    event: &BindDisplayMediaEvent,
    source_id: Option<String>,
) -> Result<GeminiLiveDisplayMediaBinding, String> {
    if event.owner.is_destroyed() || event.frame.is_destroyed() {
        return Err("Live screen capture requires the active application document.".to_owned());
    }
    NEXT_BINDING.fetch_add(1, Ordering::SeqCst);
    let requesting_url = event.frame.url();
    Ok(GeminiLiveDisplayMediaBinding {
        binding_id: format!("binding-{}", NEXT_BINDING.fetch_add(1, Ordering::SeqCst) + 1),
        document_id: event.owner.document_id(),
        owner: Arc::clone(&event.owner),
        sender: Arc::clone(&event.sender),
        frame: Arc::clone(&event.frame),
        requesting_url,
        source_id,
    })
}

/// Permission-check handler.
pub type PermissionCheckHandler =
    Arc<dyn Fn(Option<&Arc<dyn DisplayMediaContents>>, &str, &str, &DisplayPermissionDetails) -> bool + Send + Sync>;

/// Permission-request handler.
pub type PermissionRequestHandler = Arc<
    dyn Fn(&Arc<dyn DisplayMediaContents>, &str, &Arc<dyn Fn(bool) + Send + Sync>, &DisplayPermissionDetails)
        + Send
        + Sync,
>;

/// Display-media request handler.
pub type DisplayMediaRequestHandler =
    Arc<dyn Fn(&DisplayMediaRequest, &Arc<dyn Fn(DisplayStreams) + Send + Sync>) + Send + Sync>;

/// An Electron session seam.
pub trait DisplayMediaGuardSession: Send + Sync {
    /// Installs the permission-check handler.
    fn set_permission_check_handler(&self, handler: Option<PermissionCheckHandler>);
    /// Installs the permission-request handler.
    fn set_permission_request_handler(&self, handler: Option<PermissionRequestHandler>);
    /// Installs the display-media request handler.
    fn set_display_media_request_handler(
        &self,
        handler: Option<DisplayMediaRequestHandler>,
        opts: Option<DisplayMediaRequestHandlerOpts>,
    );
}

/// Resolver future.
pub type DisplaySourceResolverFuture = Pin<Box<dyn Future<Output = Option<DisplaySourceChoice>> + Send>>;

/// Picks the capture source where no system picker runs (Linux).
pub type GeminiLiveDisplaySourceResolver =
    Arc<dyn Fn(GeminiLiveDisplayMediaBinding) -> DisplaySourceResolverFuture + Send + Sync>;

type GuardedSessionCleanup = Arc<dyn Fn() + Send + Sync>;

fn guarded_sessions() -> &'static Mutex<HashMap<usize, GuardedSessionCleanup>> {
    static SESSIONS: OnceLock<Mutex<HashMap<usize, GuardedSessionCleanup>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Installs the display-capture boundary once per Electron session.
pub fn install_gemini_live_display_media_guards(
    electron_session: Arc<dyn DisplayMediaGuardSession>,
    get_bindings: Arc<dyn Fn() -> Vec<GeminiLiveDisplayMediaBinding> + Send + Sync>,
    resolve_source: Option<GeminiLiveDisplaySourceResolver>,
) -> Arc<dyn Fn() + Send + Sync> {
    let key = Arc::as_ptr(&electron_session) as *const () as usize;
    if let Some(existing) = guarded_sessions().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Arc::clone(existing);
    }
    let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let dispose: Arc<dyn Fn() + Send + Sync> = {
        let session = Arc::clone(&electron_session);
        let active = Arc::clone(&active);
        Arc::new(move || {
            if !active.swap(false, Ordering::SeqCst) {
                return;
            }
            let removed = guarded_sessions().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            let still_ours = removed.is_some();
            if still_ours {
                session.set_permission_check_handler(None);
                session.set_permission_request_handler(None);
                session.set_display_media_request_handler(None, None);
            }
        })
    };
    guarded_sessions().lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::clone(&dispose));

    let bindings_check = Arc::clone(&get_bindings);
    electron_session.set_permission_check_handler(Some(Arc::new(move |web_contents, permission, _origin, details| {
        let Some(web_contents) = web_contents else { return false };
        bindings_check().iter().any(|binding| binding.allows_permission_request(web_contents, permission, details))
    })));
    let bindings_request = Arc::clone(&get_bindings);
    electron_session.set_permission_request_handler(Some(Arc::new(
        move |web_contents, permission, callback, details| {
            let granted = bindings_request()
                .iter()
                .any(|binding| binding.allows_permission_request(web_contents, permission, details));
            callback(granted);
        },
    )));
    let bindings_display = Arc::clone(&get_bindings);
    let active_display = Arc::clone(&active);
    electron_session.set_display_media_request_handler(
        Some(Arc::new(move |request, callback| {
            let Some(resolve) = &resolve_source else {
                callback(DisplayStreams { video: None });
                return;
            };
            let bindings = bindings_display();
            let Some(binding) = bindings.iter().find(|candidate| candidate.allows_display_request(request)) else {
                callback(DisplayStreams { video: None });
                return;
            };
            let binding = binding.clone();
            let future = resolve(binding.clone());
            let active = Arc::clone(&active_display);
            let bindings_future = Arc::clone(&bindings_display);
            let request = request.clone();
            let callback = Arc::clone(callback);
            tokio::spawn(async move {
                let source = future.await;
                let still_bound = active.load(Ordering::SeqCst)
                    && bindings_future().iter().any(|candidate| candidate.binding_id == binding.binding_id)
                    && binding.allows_display_request(&request);
                callback(DisplayStreams { video: if still_bound { source } else { None } });
            });
        })),
        Some(GEMINI_LIVE_SYSTEM_PICKER_OPTIONS),
    );
    dispose
}
