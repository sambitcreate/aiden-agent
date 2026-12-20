//! Apple Foundation Models on the desktop (`foundation-models-connection.ts` as `main/index.ts`
//! and `handlers/title-providers.ts` use it): one connection, shared by chat titles and
//! Settings → Providers. It only ever runs the local helper app; nothing here uses the network.

use std::sync::Arc;
use std::time::Duration;

use aiden_chat_orchestration::foundation_models::{
    FoundationModels, FoundationModelsError, FoundationModelsStatus, HostSystem, RunHelperRequest,
};
use aiden_chat_orchestration::foundation_models_helper::{
    FoundationModelsHelper, HELPER_STOP_BUDGET, HelperLaunch, helper_app_path, helper_environment,
};
use aiden_chat_orchestration::title::ChatTitleRenameResult;
use aiden_feature_providers::{
    FoundationModelsConnectionStatus, FoundationModelsState, ProvidersHost, ProvidersReply, ProvidersRequest, RequestId,
};
use aiden_shell::host::AppleRenameState;
use aiden_ui::toast::ToastKind;

use crate::app::{App, AppEvent, LaunchEnv, UiEvent, UiSender};

/// `useFoundationModelsConnection`'s `refetchInterval` while `state === "model_preparing"`.
pub const PREPARING_RECHECK_MS: i64 = 5_000;

/// Tests only: `off` never launches the helper app, as if this build had none. The launch never
/// reads it from the process environment (`launch::ENV_NAMES`).
pub const FOUNDATION_MODELS_HELPER_ENV: &str = "AIDEN_E2E_FOUNDATION_MODELS_HELPER";

/// Window-side Apple Foundation Models status & sidebar rename state.
#[derive(Debug, Default)]
pub struct FoundationModelsUi {
    /// Whether at least one status response has arrived (`!foundationModels.isLoading`).
    pub status_answered: bool,
    /// A status check is currently in flight.
    pub checking: bool,
    /// Next automatic re-check timestamp (epoch ms) while status is `model_preparing`.
    pub recheck_at_ms: Option<i64>,
    /// `renamingWithAppleId`: the chat currently being renamed with Apple, if any.
    pub renaming_chat_id: Option<String>,
}

/// The shared connection, the capability that allows it, and the helper it runs.
#[derive(Debug)]
pub struct DesktopFoundationModels {
    supported: bool,
    connection: Arc<FoundationModels>,
    helper: Option<FoundationModelsHelper>,
}

impl DesktopFoundationModels {
    /// The connection for this launch. Nothing runs until something asks for a status or a title.
    pub fn for_launch(env: &LaunchEnv) -> Self {
        // `open` needs a home folder; a launch without one has no helper either.
        let allowed =
            env.env_snapshot.get("HOME").is_some() && env.env_snapshot.get(FOUNDATION_MODELS_HELPER_ENV) != Some("off");
        let helper = allowed.then(|| {
            let build = crate::computer_use::ComputerUseBuild::current(env.platform);
            FoundationModelsHelper::new(HelperLaunch::new(
                helper_app_path(build.is_packaged, &build.resources_path, &build.app_path),
                helper_environment(|name| env.env_snapshot.get(name).map(str::to_owned)),
            ))
        });
        let runner = helper.as_ref().map_or_else(no_helper, FoundationModelsHelper::requests);
        let host = HostSystem {
            platform: env.platform.node_name().to_owned(),
            arch: aiden_profile::capabilities::current_arch().to_owned(),
            system_version: crate::bot_computers::host_macos_version().unwrap_or_default(),
        };
        Self { helper, ..Self::with_runner(env, host, runner) }
    }

    /// A connection on `host` over `runner` (tests hand in a fake one).
    pub fn with_runner(env: &LaunchEnv, host: HostSystem, runner: Arc<RunHelperRequest>) -> Self {
        let clock = env.clock.clone();
        Self {
            supported: aiden_profile::host_platform_capabilities(&host.platform, &host.arch).apple_foundation_models,
            connection: Arc::new(FoundationModels::new(host, Arc::new(move || clock.now_ms() as f64), runner)),
            helper: None,
        }
    }

    /// `capabilities.appleFoundationModels`.
    pub fn supported(&self) -> bool {
        self.supported
    }

    /// The connection chat titles use.
    pub fn connection(&self) -> Arc<FoundationModels> {
        Arc::clone(&self.connection)
    }

    /// Answers `titleProviders:status` / `titleProviders:refresh` off the UI thread.
    pub fn answer(&self, ui: &UiSender, id: RequestId, force: bool) {
        let connection = self.supported.then(|| self.connection());
        let sender = ui.clone();
        let spawned = std::thread::Builder::new().name("foundation-models-status".to_owned()).spawn(move || {
            let status = connection.and_then(|connection| connection.status(force));
            reply(&sender, id, Ok(status.map(shown)));
        });
        if spawned.is_err() {
            reply(ui, id, Err("Couldn't refresh Apple Foundation Models.".to_owned()));
        }
    }

    /// `disposeFoundationModelsConnection()`: cancels what runs and refuses later requests.
    pub fn dispose(&self) {
        if let Some(helper) = &self.helper {
            helper.dispose();
        }
    }

    /// `settleFoundationModelsHelperStops(1_500)`: waits briefly for cancelled helpers to stop.
    pub fn settle_stops(&self) {
        if let Some(helper) = &self.helper {
            helper.settle_stops(HELPER_STOP_BUDGET);
        }
    }
}

fn no_helper() -> Arc<RunHelperRequest> {
    Arc::new(|_, _, _| {
        Err(FoundationModelsError::new("helper_missing", "The Apple Foundation Models helper is unavailable."))
    })
}

fn shown(status: FoundationModelsStatus) -> FoundationModelsConnectionStatus {
    FoundationModelsConnectionStatus { state: FoundationModelsState::from_name(&status.state), detail: status.detail }
}

fn reply(ui: &UiSender, id: RequestId, result: Result<Option<FoundationModelsConnectionStatus>, String>) {
    let reply = Box::new(ProvidersReply::FoundationModels(result));
    ui.send(UiEvent::Providers(crate::providers::Event::Request { id, reply }));
}

/// `refreshFoundationModelsStatus()`: at startup, on activation and when Providers opens. Never
/// forced: the connection's own cache limits how often the helper runs.
pub fn check_status(app: &mut App) {
    if app.services.foundation_models.supported() {
        app.foundation_models_ui.checking = true;
        app.foundation_models_ui.recheck_at_ms = None;
        app.request(ProvidersRequest::FoundationModelsStatus { force: false });
    }
}

/// Updates the window's AFM status lifecycle and schedules the 5 s automatic re-check while
/// `state === "model_preparing"` (`useFoundationModelsConnection` `refetchInterval`).
pub fn on_status_reply(
    app: &mut App,
    result: &Result<Option<FoundationModelsConnectionStatus>, String>,
    tx: &mut rune::Tx,
) {
    app.foundation_models_ui.checking = false;
    app.foundation_models_ui.status_answered = true;
    let preparing = matches!(
        result,
        Ok(Some(status)) if status.state == FoundationModelsState::ModelPreparing
    );
    if preparing && app.services.foundation_models.supported() {
        app.foundation_models_ui.recheck_at_ms = Some(app.now() + PREPARING_RECHECK_MS);
        tx.wake_after(Duration::from_millis(PREPARING_RECHECK_MS.unsigned_abs()));
    } else {
        app.foundation_models_ui.recheck_at_ms = None;
    }
}

/// Drives the 5 s automatic re-check while status is `model_preparing`.
pub fn tick(app: &mut App, tx: &mut rune::Tx) -> bool {
    if app.foundation_models_ui.checking || !app.services.foundation_models.supported() {
        return false;
    }
    let Some(due) = app.foundation_models_ui.recheck_at_ms else {
        return false;
    };
    let now = app.now();
    if now >= due {
        check_status(app);
        return true;
    }
    tx.wake_after(Duration::from_millis((due - now).clamp(1, PREPARING_RECHECK_MS).unsigned_abs()));
    false
}

/// `chat-sidebar.tsx`: visibility and state of the "Rename with Apple" row-menu item.
pub fn apple_rename_state(app: &App) -> Option<AppleRenameState> {
    if !app.services.foundation_models.supported() {
        return None;
    }
    let status = app.providers_ui.foundation_models.as_ref();
    let checking = !app.foundation_models_ui.status_answered && status.is_none();
    if app.foundation_models_ui.status_answered && status.is_none() {
        // `foundationModels.data === null`: hide the item.
        return None;
    }
    let ready = status.is_some_and(|s| s.state == FoundationModelsState::Ready);
    let detail = if checking {
        "Checking Apple Foundation Models availability.".to_owned()
    } else {
        status.map(|s| s.detail.clone()).unwrap_or_else(|| "Apple Foundation Models are unavailable.".to_owned())
    };
    Some(AppleRenameState {
        ready,
        checking,
        detail,
        renaming_chat_id: app.foundation_models_ui.renaming_chat_id.clone(),
    })
}

/// `chat-sidebar.tsx::renameWithApple` → `chats:renameWithFoundationModels`.
pub fn rename_chat_with_apple(app: &mut App, chat_id: &str) {
    if app.foundation_models_ui.renaming_chat_id.is_some() {
        return;
    }
    let Some(state) = apple_rename_state(app) else {
        return;
    };
    if !state.ready {
        app.toast_now(ToastKind::Info, &state.detail, None);
        return;
    }
    let titles = app.services.titles.get().cloned().unwrap_or_else(|| {
        let runtime = crate::turns::generation::PiRuntime::new(
            app.env.clock.clone(),
            app.services.providers.clone(),
            crate::providers::credential_source(app.services.provider_services.clone()),
            app.env.redirect.clone(),
        );
        crate::turns::titles::desktop_chat_titles(&app.services, &app.env, &runtime)
    });
    let id = chat_id.to_owned();
    app.foundation_models_ui.renaming_chat_id = Some(id.clone());
    let ui = app.services.ui.clone();
    let spawned = std::thread::Builder::new().name("foundation-models-rename".to_owned()).spawn(move || {
        let result = titles.rename_with_foundation_models(&id, true);
        ui.send(UiEvent::App(AppEvent::AppleRenameFinished { chat_id: id, result }));
    });
    if spawned.is_err() {
        finish_apple_rename(app, chat_id, Err("Apple couldn't rename that chat.".to_owned()));
    }
}

/// Handles the completion of `rename_chat_with_apple` on the UI thread (`chat-sidebar.tsx`).
pub fn finish_apple_rename(app: &mut App, chat_id: &str, result: Result<ChatTitleRenameResult, String>) {
    if app.foundation_models_ui.renaming_chat_id.as_deref() == Some(chat_id) {
        app.foundation_models_ui.renaming_chat_id = None;
    }
    match result {
        Ok(renamed) => {
            app.reload_chats();
            app.sync();
            if renamed.changed {
                app.toast_now(ToastKind::Success, &format!("Renamed to “{}”.", renamed.title()), None);
            } else {
                app.toast_now(ToastKind::Info, &format!("“{}” already fits this chat.", renamed.title()), None);
            }
        }
        Err(error) => {
            let message = if error.is_empty() { "Apple couldn't rename that chat." } else { &error };
            app.toast_error_now(message, None);
            check_status(app);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;
    use aiden_core::{EnvSnapshot, FakeClock, Platform, SequentialIds};

    fn launch_env(platform: Platform, pairs: &[(&str, &str)]) -> LaunchEnv {
        LaunchEnv {
            platform,
            env_snapshot: EnvSnapshot::from_pairs(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))),
            clock: Arc::new(FakeClock::new(1_767_225_600_000)),
            ids: Arc::new(SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 900.0),
            version: "0.1.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::new()),
            redirect: None,
            transcript_image_allow_address: None,
        }
    }

    #[test]
    fn for_launch_gates_helper_by_env_home_and_platform() {
        let disabled = DesktopFoundationModels::for_launch(&launch_env(
            Platform::MacOs,
            &[("HOME", "/tmp/home"), (FOUNDATION_MODELS_HELPER_ENV, "off")],
        ));
        assert!(disabled.helper.is_none(), "off disables real helper launching");
        assert!(disabled.supported());

        let no_home = DesktopFoundationModels::for_launch(&launch_env(Platform::MacOs, &[]));
        assert!(no_home.helper.is_none(), "missing HOME disables real helper launching");

        let linux = DesktopFoundationModels::for_launch(&launch_env(
            Platform::Linux,
            &[("HOME", "/tmp/home"), (FOUNDATION_MODELS_HELPER_ENV, "off")],
        ));
        assert!(!linux.supported());
        assert!(linux.connection().status(false).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn quit_dispose_and_settle_cancels_running_helper() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tmp")).unwrap();
        let app_bundle = dir.path().join("Aiden Foundation Models Helper.app");
        std::fs::create_dir(&app_bundle).unwrap();
        let open = dir.path().join("open");
        let marker = dir.path().join("running");
        std::fs::write(
            &open,
            format!(
                "#!/bin/sh\ntouch '{}'\nwhile [ -d '{}' ]; do sleep 0.02; done\n",
                marker.display(),
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o700)).unwrap();

        let helper = FoundationModelsHelper::new(HelperLaunch {
            open_program: open,
            helper_app: app_bundle,
            temp_dir: dir.path().join("tmp"),
            env: helper_environment(|_| None),
        });
        let env = launch_env(Platform::MacOs, &[("HOME", "/tmp/home")]);
        let host =
            HostSystem { platform: "darwin".to_owned(), arch: "arm64".to_owned(), system_version: "26.0".to_owned() };
        let fm = Arc::new(DesktopFoundationModels {
            helper: Some(helper.clone()),
            ..DesktopFoundationModels::with_runner(&env, host, helper.requests())
        });
        let fm_bg = Arc::clone(&fm);
        let handle = std::thread::spawn(move || fm_bg.connection().title("Plan trip", None));
        let (_never, tick) = std::sync::mpsc::channel::<()>();
        for _ in 0..500 {
            if marker.exists() {
                break;
            }
            tick.recv_timeout(Duration::from_millis(10)).ok();
        }
        assert!(marker.exists(), "helper started");
        fm.dispose();
        fm.settle_stops();
        let err = handle.join().unwrap().unwrap_err();
        assert_eq!(err.code, "cancelled");
    }
}
