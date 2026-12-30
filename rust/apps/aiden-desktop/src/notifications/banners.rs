//! The one place banners are shown from, and what a click on one opens.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Platform;
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};
use aiden_shell_core::route::Route;

use super::native::{NativeNotifications, is_installed_app};
use super::{CommandNotifications, NoNotifications};
use crate::app::{App, AppEvent, LaunchEnv, UiEvent, UiSender};

/// What a click on a banner does. It may run on any thread.
pub type BannerClick = Arc<dyn Fn() + Send + Sync>;

/// What a banner is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BannerPlace {
    /// Aiden's window as it is: a connection request shows its card there.
    Window,
    Chat(String),
    /// The Bot's chat (`/bots/<id>/chat`).
    Bot(String),
    /// A background helper in its chat (`/chat/<id>?subagentRunId=<run>`).
    Helper {
        chat_id: String,
        run_id: String,
    },
}

/// The app's banners.
pub struct Banners {
    backend: Mutex<Arc<dyn PairingRequestNotifierSystem>>,
    ui: UiSender,
    /// The app's background runtime, once it runs: senders look things up on it after a click.
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    /// The last click's token, with which a Wayland window takes the focus.
    activation: Arc<Mutex<Option<String>>>,
}

/// Any of these in the environment means that nobody looks at this launch.
const UNATTENDED: [&str; 6] =
    ["AIDEN_E2E_KEEP_AWAKE_LOG", "AIDEN_TEST_MODE", "AIDEN_HEADLESS", "CI", "VITEST", "PLAYWRIGHT_TEST"];

fn is_unattended(env: &LaunchEnv) -> bool {
    cfg!(test)
        || env.redirect.is_some()
        || UNATTENDED.iter().any(|name| env.env_snapshot.get(name).is_some())
        // Only a test binds loopback alone.
        || env.env_snapshot.get("AIDEN_REMOTE_LOOPBACK_ONLY") == Some("1")
}

impl Banners {
    /// The banners of this launch: none in tests and unattended runs.
    pub fn for_launch(env: &LaunchEnv, ui: UiSender) -> Self {
        let activation: Arc<Mutex<Option<String>>> = Arc::default();
        let executable = std::env::current_exe().ok();
        let backend: Arc<dyn PairingRequestNotifierSystem> = if is_unattended(env) {
            Arc::new(NoNotifications)
        } else if is_installed_app(Platform::current(), executable.as_deref(), cfg!(debug_assertions)) {
            let token = Arc::clone(&activation);
            Arc::new(NativeNotifications::start(move |given| {
                *token.lock().unwrap_or_else(PoisonError::into_inner) = given;
            }))
        } else {
            Arc::new(CommandNotifications::new())
        };
        Self { backend: Mutex::new(backend), ui, runtime: Mutex::default(), activation }
    }

    /// Shows banners through `backend` from now on (a test's own).
    pub fn set_backend(&self, backend: Arc<dyn PairingRequestNotifierSystem>) {
        *self.backend.lock().unwrap_or_else(PoisonError::into_inner) = backend;
    }

    /// Clicks may use the app's background runtime from now on.
    pub(crate) fn run_clicks_on(&self, runtime: tokio::runtime::Handle) {
        *self.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
    }

    /// A click that brings Aiden's window forward and opens `place` in it.
    pub fn opening(&self, place: BannerPlace) -> BannerClick {
        let ui = self.ui.clone();
        Arc::new(move || ui.send(UiEvent::App(AppEvent::BannerClicked(place.clone()))))
    }

    /// Shows a banner. Nothing happens, and that is no failure, where the system has none.
    pub fn show(&self, title: &str, body: &str, click: BannerClick) -> Result<(), String> {
        if !self.is_supported() {
            return Ok(());
        }
        let content = PairingRequestNotificationContent { title: title.to_owned(), body: body.to_owned() };
        self.notify(&content, click).map_err(|()| "System notification could not be posted.".to_owned())
    }

    fn backend(&self) -> Arc<dyn PairingRequestNotifierSystem> {
        Arc::clone(&self.backend.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl PairingRequestNotifierSystem for Banners {
    fn is_supported(&self) -> bool {
        self.backend().is_supported()
    }

    /// The system calls `click` on a thread of its own, outside the app's runtime.
    fn notify(&self, content: &PairingRequestNotificationContent, click: BannerClick) -> Result<(), ()> {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let click: BannerClick = Arc::new(move || {
            let _entered = runtime.as_ref().map(tokio::runtime::Handle::enter);
            click();
        });
        self.backend().notify(content, click)
    }
}

impl std::fmt::Debug for Banners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Banners").finish_non_exhaustive()
    }
}

impl App {
    /// `deliverMainWindowNotification`: the window comes to the front, opened again if it was
    /// closed, before a clicked banner shows something in it.
    pub(crate) fn come_forward_for_banner(&mut self) {
        let token = self.services.banners.activation.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.show_main_window();
        if let Some(token) = token {
            self.navigation.main_window.activate(token);
        }
    }
}

/// A banner was clicked (`requestAppPath`). Unfinished work holds the person where they are, as it
/// does for every other way out of a chat.
pub fn open(app: &mut App, place: BannerPlace) {
    app.come_forward_for_banner();
    match place {
        BannerPlace::Window => {}
        BannerPlace::Chat(chat_id) => app.go_to(Route::Chat { chat_id }),
        BannerPlace::Bot(bot_id) => app.open_bot_route(&bot_id),
        BannerPlace::Helper { chat_id, run_id } => app.open_subagent_for_chat(&chat_id, &run_id),
    }
    app.sync();
}

impl crate::bots::tools::DesktopBannerSink for Banners {
    fn show(
        &self,
        banner: crate::bots::tools::DesktopBannerRecord,
        on_click: Option<BannerClick>,
    ) -> Result<(), String> {
        Self::show(self, &banner.title, &banner.body, on_click.unwrap_or_else(|| Arc::new(|| {})))
    }
}
