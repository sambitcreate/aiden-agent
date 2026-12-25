//! Desktop Computer Use and Form Fill integration (`aiden-computer-use`).
//!
//! Wires the real `ComputerUseStatusService`, `ComputerUseSettingsCoordinator`,
//! `ComputerUseController`, `FormFillArtifactStore`, `clear_all_computer_use_allowed`,
//! and the `computer_use` `AgentTool` into `aiden-desktop`.
//!
//! Production source builds report `production_build_required` and never spawn
//! unsigned helpers or prompt macOS TCC unasked. E2E tests inject a fake
//! `CuaDriverHostFactory` behind the real trait via [`DesktopComputerUse::set_driver_factory_for_tests`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_approvals::approval_mode::ApprovalMode;
use aiden_chat_orchestration::service::{
    ApprovalAsk, ToolAccessCall, ToolAccessCards, ToolAccessGate, ToolAccessVerdict,
};
use aiden_chats::ChatStore;
use aiden_computer_use::access_gate::{
    AccessGateStatus, AccessPromptOutcome, ComputerUseAccessDecision, ComputerUseAccessGate,
    ComputerUseAccessGateDependencies, ComputerUseGrantState, clear_all_computer_use_allowed,
    reset_computer_use_grants_with_state,
};
use aiden_computer_use::contract::{COMPUTER_USE_TOOL_DESCRIPTION, COMPUTER_USE_TOOL_NAME, CuaDriverError};
use aiden_computer_use::controller::{ComputerUseController, ToolContentBlock};
use aiden_computer_use::driver::{CuaDriverHostFactory, CuaDriverHostLike};
use aiden_computer_use::form_fill::artifacts::{FormFillArtifactStore, FormFillArtifactStoreDeps};
use aiden_computer_use::generation_gate::{
    ComputerUseActivationEntry, ComputerUseGenerationGate, activate_computer_use_stream,
};
use aiden_computer_use::platform::{ComputerUseStatus, computer_use_supported, unsupported_computer_use_status};
use aiden_computer_use::settings::{ComputerUseSettingsCoordinator, ComputerUseSettingsDependencies, IsCurrent};
use aiden_computer_use::status::{
    ComputerUseStatusDependencies, ComputerUseStatusService, RequestPermissionsOptions, StatusQueryOptions,
};
use aiden_computer_use::tool::computer_use_tool_parameters_schema;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, Platform};
use aiden_feature_approvals::ComputerUseReadinessState;
use aiden_json::{Object, Value};
use aiden_pi_ai::{Content, ImageContent};
use aiden_settings_service::SettingsEffects;
use aiden_tools::seam::ExecutionMode;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::app::{AppEvent, UiEvent, UiSender};

/// Injectable driver host factory (real signed broker in packaged macOS builds, fake in tests).
pub type DriverFactorySlot = Arc<Mutex<Option<Arc<dyn CuaDriverHostFactory>>>>;

/// Where this build keeps its Computer Use helper (`CuaDriverPathOptions` in `runtime.ts`):
/// `app.isPackaged`, `process.resourcesPath` and `app.getAppPath()`.
#[derive(Debug, Clone)]
pub struct ComputerUseBuild {
    /// `app.isPackaged`: a release build inside a macOS `.app` bundle.
    pub is_packaged: bool,
    /// `process.resourcesPath`: `<Aiden.app>/Contents/Resources` (the helper is in `Contents/Helpers`).
    pub resources_path: PathBuf,
    /// `app.getAppPath()`: the source checkout in a development build (its helper is
    /// `build/computer-use/CuaDriver.app`, made by `npm run computer-use:vendor`).
    pub app_path: PathBuf,
}

impl ComputerUseBuild {
    /// This running build.
    #[must_use]
    pub fn current(platform: Platform) -> Self {
        let exe = std::env::current_exe().ok();
        let is_packaged = aiden_profile::is_packaged_build_for(platform, exe.as_deref(), cfg!(debug_assertions));
        // `<Aiden.app>/Contents/MacOS/<exe>` → `<Aiden.app>/Contents/Resources`.
        let resources_path = exe
            .as_deref()
            .and_then(std::path::Path::parent)
            .and_then(std::path::Path::parent)
            .map(|contents| contents.join("Resources"))
            .unwrap_or_default();
        // `rust/apps/aiden-desktop` → the checkout root, as Electron's app path is in development.
        let app_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        Self { is_packaged, resources_path, app_path }
    }
}

/// Places the bridge's caller channel at fd 3 and its readiness pipe at fd 4 between fork and
/// exec, as Node's `stdio: ["pipe", "pipe", "pipe", "ipc", "pipe"]` does.
struct ForkBridgeSpawner;

impl aiden_computer_use::process_launcher::BridgeChildSpawner for ForkBridgeSpawner {
    #[allow(unsafe_code, reason = "a pre-exec hook is the only way to place a descriptor at a fixed number")]
    fn arrange(
        &self,
        command: &mut tokio::process::Command,
        ipc: &std::os::fd::OwnedFd,
        ready: &std::os::fd::OwnedFd,
    ) -> std::io::Result<()> {
        use std::os::fd::AsRawFd as _;
        let ipc = ipc.as_raw_fd();
        let ready = ready.as_raw_fd();
        // SAFETY: the hook runs in the forked child before exec and only makes fcntl(2)/dup2(2)
        // system calls through rustix, which are async-signal-safe; it allocates nothing and
        // takes no locks. Every descriptor it names is open in the child: `ipc` and `ready` are
        // inherited copies of the parent's live descriptors, and 3/4 are overwritten by dup2.
        unsafe {
            command.pre_exec(move || {
                place_descriptor_in_child(ipc, ready)?;
                Ok(())
            });
        }
        Ok(())
    }
}

/// In the forked child: `ipc` → fd 3 and `ready` → fd 4, both inheritable across exec.
#[allow(unsafe_code, reason = "borrows raw descriptors inside the pre-exec hook")]
fn place_descriptor_in_child(ipc: i32, ready: i32) -> std::io::Result<()> {
    use rustix::io::{FdFlags, dup2, fcntl_dupfd_cloexec, fcntl_setfd};
    use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
    // SAFETY: `ipc` and `ready` are open in the child (inherited, CLOEXEC until exec).
    let (ipc_fd, ready_fd) = unsafe { (BorrowedFd::borrow_raw(ipc), BorrowedFd::borrow_raw(ready)) };
    // Move `ready` out of the way first when it sits on fd 3, so placing `ipc` cannot clobber it.
    let moved_ready = if ready == 3 { Some(fcntl_dupfd_cloexec(ready_fd, 10)?) } else { None };
    for (source, target) in [(ipc_fd, 3), (moved_ready.as_ref().map_or(ready_fd, AsFd::as_fd), 4)] {
        if source.as_raw_fd() == target {
            // dup2 onto itself keeps FD_CLOEXEC: clear it so the descriptor survives exec.
            fcntl_setfd(source, FdFlags::empty())?;
            continue;
        }
        // SAFETY: `target` is a descriptor number this child owns from here on; dup2 replaces
        // whatever it held. The OwnedFd is forgotten, never closed, so exec inherits it.
        let mut owned = unsafe { OwnedFd::from_raw_fd(target) };
        let placed = dup2(source, &mut owned);
        std::mem::forget(owned);
        placed?;
    }
    Ok(())
}

struct ProductionOrTestFactory {
    platform: Platform,
    override_factory: DriverFactorySlot,
    build: ComputerUseBuild,
    /// `process.env`, filtered by `buildCuaDriverEnvironment` for every helper process.
    base_env: Mutex<std::collections::BTreeMap<String, String>>,
}

#[async_trait]
impl CuaDriverHostFactory for ProductionOrTestFactory {
    /// `createCuaDriverHost(signal)`.
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        let factory = { self.override_factory.lock().unwrap_or_else(PoisonError::into_inner).clone() };
        if let Some(factory) = factory {
            return factory.create_host(cancel).await;
        }
        if self.platform != Platform::MacOs {
            return Err(CuaDriverError::new(
                "unsupported_platform",
                "Aiden Computer Use requires macOS 14.4 or newer.",
            ));
        }
        // `resolveCuaDriverInstallation(...)`: a packaged app keeps its bundled helper even with an
        // isolated development profile.
        let installation = aiden_computer_use::binary::resolve_cua_driver_installation(
            &aiden_computer_use::binary::CuaDriverPathOptions {
                app_path: self.build.app_path.clone(),
                is_packaged: self.build.is_packaged,
                platform: platform_wire(self.platform).to_owned(),
                resources_path: self.build.resources_path.clone(),
            },
            Some(cancel),
        )
        .await?;
        // `new CuaDriverHost({ invocation, broker: { appPath } })`: production verifies the exact
        // live bridge process, and the broker starts through LaunchServices.
        let mut options = aiden_computer_use::host::CuaDriverHostOptions::new(
            installation.invocation.clone(),
            installation.broker_app_path.clone(),
            PathBuf::from("/tmp"),
        );
        options.base_env = self.base_env.lock().unwrap_or_else(PoisonError::into_inner).clone();
        options.verifier = Some(Arc::new(aiden_computer_use::process_launcher::CodesignBridgeVerifier));
        let launcher = aiden_computer_use::process_launcher::ProcessBridgePairLauncher::new(
            installation.invocation,
            Arc::new(ForkBridgeSpawner),
        );
        Ok(Arc::new(Arc::new(aiden_computer_use::host::CuaDriverHost::new(options, Arc::new(launcher)))))
    }
}

struct DesktopStatusDeps {
    platform: Platform,
    stores: Arc<PortableConfigStores>,
    factory: Arc<ProductionOrTestFactory>,
    clock: Arc<dyn Clock>,
}

#[async_trait]
impl ComputerUseStatusDependencies for DesktopStatusDeps {
    async fn is_enabled(&self) -> Result<bool, CuaDriverError> {
        let enabled = self
            .stores
            .settings
            .load()
            .ok()
            .and_then(|doc| doc.get("settings").and_then(|s| s.get("computerUseEnabled")).and_then(Value::as_bool))
            .unwrap_or(false);
        Ok(enabled)
    }

    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        if !computer_use_supported(platform_wire(self.platform)) {
            return Err(CuaDriverError::new(
                "unsupported_platform",
                "Aiden Computer Use requires macOS 14.4 or newer.",
            ));
        }
        self.factory.create_host(cancel).await
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms().max(0) as u64
    }
}

struct DesktopSettingsDeps {
    platform: Platform,
    generation_gate: Arc<ComputerUseGenerationGate>,
    grant_state: Arc<ComputerUseGrantState>,
    stores: Arc<PortableConfigStores>,
    runtime_enabled: Arc<AtomicBool>,
    controllers: Arc<Mutex<HashMap<String, Arc<ComputerUseController>>>>,
    status_service: Arc<ComputerUseStatusService>,
    streams: Arc<StreamRegistry>,
}

#[async_trait]
impl ComputerUseSettingsDependencies for DesktopSettingsDeps {
    async fn read_persisted(&self) -> Result<bool, String> {
        Ok(computer_use_supported(platform_wire(self.platform))
            && self
                .stores
                .settings
                .load()
                .ok()
                .and_then(|doc| doc.get("settings").and_then(|s| s.get("computerUseEnabled")).and_then(Value::as_bool))
                .unwrap_or(false))
    }

    async fn persist(&self, enabled: bool, is_current: IsCurrent) -> Result<(), String> {
        if enabled && !computer_use_supported(platform_wire(self.platform)) {
            return Err("Computer Use is not available on this platform.".to_owned());
        }
        if !is_current() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        self.stores
            .settings
            .update(
                |doc| {
                    if !doc.is_object() {
                        *doc = Value::Object(Object::new());
                    }
                    if let Some(root) = doc.as_object_mut() {
                        if !root.get("settings").is_some_and(Value::is_object) {
                            root.insert("settings", Value::Object(Object::new()));
                        }
                        if let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) {
                            settings.insert("computerUseEnabled", Value::Bool(enabled));
                            // Turning the beta off also turns off Always allow, so re-enabling it
                            // never silently means "always".
                            if !enabled {
                                settings.insert("computerUseAlwaysAllow", Value::Bool(false));
                            }
                        }
                    }
                    Ok(())
                },
                &|| is_current(),
                None,
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn set_runtime_enabled(&self, enabled: bool) {
        self.runtime_enabled.store(enabled, Ordering::SeqCst);
        self.status_service.invalidate();
    }

    /// `revokeComputerUseGrants(); llmClient.cancelComputerUseGenerations()`.
    fn cancel_computer_use_generations(&self) {
        self.grant_state.revoke();
        cancel_computer_use_generations(&self.generation_gate, &self.streams, &self.controllers, false);
    }
}

/// The runtime's Stop for one stream (`llmClient.cancel(streamId, "computer_use_disabled")`).
pub type StreamCanceller = Arc<dyn Fn(&str) + Send + Sync>;

/// Each chat's latest stream offered `computer_use`, and the runtime's Stop.
#[derive(Default)]
struct StreamRegistry {
    streams: Mutex<HashMap<String, Weak<ComputerUseStream>>>,
    canceller: Mutex<Option<StreamCanceller>>,
}

/// `llmClient.cancelComputerUseGenerations()`: closes the generation gate (streams offered the
/// tool can no longer start using it) and stops every stream already using Computer Use
/// (`activatedComputerUseStreamIds`) with the `computer_use_disabled` origin. Their controllers
/// close as the streams end; any still registered close now.
fn cancel_computer_use_generations(
    generation_gate: &ComputerUseGenerationGate,
    streams: &StreamRegistry,
    controllers: &Mutex<HashMap<String, Arc<ComputerUseController>>>,
    close_off_thread: bool,
) {
    generation_gate.close();
    let activated: Vec<String> = streams
        .streams
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .filter_map(Weak::upgrade)
        .filter_map(|stream| stream.activated_stream_id.lock().unwrap_or_else(PoisonError::into_inner).clone())
        .collect();
    let canceller = streams.canceller.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(cancel) = canceller {
        for stream_id in &activated {
            cancel(stream_id);
        }
    }
    let active: Vec<Arc<ComputerUseController>> = {
        let mut guard = controllers.lock().unwrap_or_else(PoisonError::into_inner);
        guard.drain().map(|(_, c)| c).collect()
    };
    for controller in active {
        if close_off_thread {
            close_in_background(controller);
        } else {
            drop(block_on_cu(controller.close_and_settle()));
        }
    }
}

fn platform_wire(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "darwin",
        Platform::Linux => "linux",
        Platform::Other => "other",
    }
}

fn block_on_cu<F: std::future::Future>(future: F) -> F::Output {
    if let Ok(handle) = tokio::runtime::Handle::try_current()
        && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
    {
        tokio::task::block_in_place(|| handle.block_on(future))
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("computer use runtime: {e}"));
        rt.block_on(future)
    }
}

/// Distinguishes each turn's controller generation id.
static STREAM_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Process-wide Computer Use & Form Fill service held on `Services`.
pub struct DesktopComputerUse {
    platform: Platform,
    stores: Arc<PortableConfigStores>,
    chats: Arc<ChatStore>,
    factory: Arc<ProductionOrTestFactory>,
    override_factory: DriverFactorySlot,
    runtime_enabled: Arc<AtomicBool>,
    status_service: Arc<ComputerUseStatusService>,
    settings_coordinator: Arc<ComputerUseSettingsCoordinator>,
    controllers: Arc<Mutex<HashMap<String, Arc<ComputerUseController>>>>,
    cached_status: Arc<Mutex<Option<Result<ComputerUseStatus, String>>>>,
    /// Bumped whenever the cached status is written or cleared outside the background probe, so a
    /// probe that started before can't overwrite newer state with its older answer.
    status_epoch: Arc<AtomicU64>,
    /// A background first probe is running ([`Self::status_snapshot`]).
    status_probing: Arc<AtomicBool>,
    permission_request_error: Mutex<Option<String>>,
    form_fill_store: FormFillArtifactStore,
    form_fill_state_override: Mutex<Option<String>>,
    /// `computerUseGenerationGate`: closed when the beta turns off.
    generation_gate: Arc<ComputerUseGenerationGate>,
    /// Per-app grant revision and reset fence (`ComputerUseGrantState`).
    grant_state: Arc<ComputerUseGrantState>,
    /// Each chat's latest stream that was offered `computer_use`. The turn's tool owns it, so it
    /// ends (and its controller closes) when the turn lets go of its tools.
    streams: Arc<StreamRegistry>,
    ui: UiSender,
}

impl DesktopComputerUse {
    /// Creates the service over the profile's stores and chat store without starting any helper.
    pub fn new(
        platform: Platform,
        user_data: PathBuf,
        stores: Arc<PortableConfigStores>,
        chats: Arc<ChatStore>,
        clock: Arc<dyn Clock>,
        ui: UiSender,
    ) -> Self {
        Self::new_with_grant_state(
            platform,
            user_data,
            stores,
            chats,
            clock,
            ui,
            Arc::new(ComputerUseGrantState::new()),
        )
    }

    /// Creates the service sharing `grant_state` with [`DesktopSettingsEffects`].
    pub fn new_with_grant_state(
        platform: Platform,
        user_data: PathBuf,
        stores: Arc<PortableConfigStores>,
        chats: Arc<ChatStore>,
        clock: Arc<dyn Clock>,
        ui: UiSender,
        grant_state: Arc<ComputerUseGrantState>,
    ) -> Self {
        let initial_enabled = stores
            .settings
            .load()
            .ok()
            .and_then(|doc| doc.get("settings").and_then(|s| s.get("computerUseEnabled")).and_then(Value::as_bool))
            .unwrap_or(false);
        let runtime_enabled = Arc::new(AtomicBool::new(initial_enabled));
        let override_factory: DriverFactorySlot = Arc::new(Mutex::new(None));
        let factory = Arc::new(ProductionOrTestFactory {
            platform,
            override_factory: Arc::clone(&override_factory),
            build: ComputerUseBuild::current(platform),
            base_env: Mutex::new(std::collections::BTreeMap::new()),
        });
        let status_service = Arc::new(ComputerUseStatusService::new(Arc::new(DesktopStatusDeps {
            platform,
            stores: Arc::clone(&stores),
            factory: Arc::clone(&factory),
            clock: Arc::clone(&clock),
        })));
        let controllers = Arc::new(Mutex::new(HashMap::new()));
        let generation_gate = Arc::new(ComputerUseGenerationGate::new());
        let streams = Arc::new(StreamRegistry::default());
        let settings_coordinator = Arc::new(ComputerUseSettingsCoordinator::new(Arc::new(DesktopSettingsDeps {
            platform,
            generation_gate: Arc::clone(&generation_gate),
            grant_state: Arc::clone(&grant_state),
            stores: Arc::clone(&stores),
            runtime_enabled: Arc::clone(&runtime_enabled),
            controllers: Arc::clone(&controllers),
            status_service: Arc::clone(&status_service),
            streams: Arc::clone(&streams),
        })));
        let form_fill_store = FormFillArtifactStore::new(FormFillArtifactStoreDeps {
            root_dir: user_data.join("models").join("form-fill"),
            on_status_changed: None,
            fetcher: None,
            files: None,
            supported: None,
            now_ms: Some(Arc::new(move || clock.now_ms().max(0) as u64)),
            rename: None,
        });
        Self {
            platform,
            stores,
            chats,
            factory,
            override_factory,
            runtime_enabled,
            status_service,
            settings_coordinator,
            controllers,
            cached_status: Arc::new(Mutex::new(None)),
            status_epoch: Arc::new(AtomicU64::new(0)),
            status_probing: Arc::new(AtomicBool::new(false)),
            permission_request_error: Mutex::new(None),
            form_fill_store,
            form_fill_state_override: Mutex::new(None),
            generation_gate,
            grant_state,
            streams,
            ui,
        }
    }

    /// Hands the service the runtime's Stop, so turning Computer Use off or resetting chat
    /// permissions stops the streams already using it (`llmClient.cancel(streamId,
    /// "computer_use_disabled")`).
    pub fn set_stream_canceller(&self, canceller: StreamCanceller) {
        *self.streams.canceller.lock().unwrap_or_else(PoisonError::into_inner) = Some(canceller);
    }

    /// True when this host platform exposes Computer Use (`darwin`).
    pub fn supported(&self) -> bool {
        computer_use_supported(platform_wire(self.platform))
    }

    /// True when the persisted/runtime Computer Use beta toggle is enabled.
    pub fn is_enabled(&self) -> bool {
        self.stores
            .settings
            .load()
            .ok()
            .and_then(|doc| doc.get("settings").and_then(|s| s.get("computerUseEnabled")).and_then(Value::as_bool))
            .unwrap_or_else(|| self.runtime_enabled.load(Ordering::SeqCst))
    }

    /// `computerUseCanEverRun()`: the model is offered `computer_use` only on a build that can run
    /// it. That needs the signed cua-driver helper host, which this build does not carry yet
    /// (signed packaging is v1.0), so like an unpackaged TS build it is never offered, unless a
    /// driver host factory stands in for the packaged helper.
    pub fn can_ever_run(&self) -> bool {
        self.supported()
            && (self.factory.build.is_packaged
                || self.override_factory.lock().unwrap_or_else(PoisonError::into_inner).is_some())
    }

    /// `process.env` for the helper processes (`buildCuaDriverEnvironment(process.env, ...)`).
    #[must_use]
    pub fn with_base_env(self, env: &aiden_core::EnvSnapshot) -> Self {
        *self.factory.base_env.lock().unwrap_or_else(PoisonError::into_inner) =
            env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        self
    }

    fn stream(&self, chat_id: &str) -> Option<Arc<ComputerUseStream>> {
        self.streams.streams.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).and_then(Weak::upgrade)
    }

    /// The `computer_use` access gate for `chat_id`'s turn (`authorizeComputerUseAccess` in
    /// `llm-client.ts`), run by the generation service before each call. `mode` is the run's
    /// approval mode now.
    pub fn access_gate(self: &Arc<Self>, mode: Option<ApprovalMode>) -> Arc<dyn ToolAccessGate> {
        Arc::new(DesktopComputerUseAccess { service: Arc::clone(self), mode })
    }

    async fn gate_status(&self, force: bool, cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String> {
        let status = if self.supported() {
            self.status_service.status(StatusQueryOptions { force, cancel }).await.map_err(|e| e.message)?
        } else {
            unsupported_computer_use_status()
        };
        Ok(AccessGateStatus { ready: status.ready, available: status.available, detail: status.detail })
    }

    /// Tests only: inject a fake `CuaDriverHostFactory` (e.g. `FakeCuaDriver`) so tests run the
    /// real Computer Use controller/status/settings pipeline without touching macOS TCC or screen.
    #[doc(hidden)]
    pub fn set_driver_factory_for_tests(&self, factory: Option<Arc<dyn CuaDriverHostFactory>>) {
        *self.override_factory.lock().unwrap_or_else(PoisonError::into_inner) = factory;
        self.status_service.invalidate();
        self.store_status(None);
    }

    /// Tests only: override the Form Fill model state string shown in Settings.
    #[doc(hidden)]
    pub fn set_form_fill_state_for_tests(&self, state: Option<String>) {
        *self.form_fill_state_override.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    /// Writes (or clears) the cached status; an older background probe still running is ignored.
    fn store_status(&self, status: Option<Result<ComputerUseStatus, String>>) {
        let mut cached = self.cached_status.lock().unwrap_or_else(PoisonError::into_inner);
        self.status_epoch.fetch_add(1, Ordering::SeqCst);
        *cached = status;
    }

    /// The latest cached status. With nothing cached yet it answers `None` ("Checking…", as the
    /// renderer shows while `computerUse:status` is in flight) and probes on a background thread,
    /// which posts [`AppEvent::ComputerUseChanged`] when the answer lands: a view never waits on
    /// the driver.
    pub fn status_snapshot(&self) -> Option<Result<ComputerUseStatus, String>> {
        if !self.supported() {
            return Some(Ok(unsupported_computer_use_status()));
        }
        let cached = self.cached_status.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = cached.clone() {
            return Some(existing);
        }
        let epoch = self.status_epoch.load(Ordering::SeqCst);
        drop(cached);
        if self.status_probing.swap(true, Ordering::SeqCst) {
            return None;
        }
        let (service, cache, epochs, probing, ui) = (
            Arc::clone(&self.status_service),
            Arc::clone(&self.cached_status),
            Arc::clone(&self.status_epoch),
            Arc::clone(&self.status_probing),
            self.ui.clone(),
        );
        let probe = move || {
            let fresh =
                block_on_cu(service.status(StatusQueryOptions { force: false, cancel: None })).map_err(|e| e.message);
            {
                let mut cached = cache.lock().unwrap_or_else(PoisonError::into_inner);
                if epochs.load(Ordering::SeqCst) == epoch && cached.is_none() {
                    *cached = Some(fresh);
                }
            }
            probing.store(false, Ordering::SeqCst);
            let _ = ui.try_send(UiEvent::App(AppEvent::ComputerUseChanged));
        };
        if let Err(error) = std::thread::Builder::new().name("aiden-computer-use-status".to_owned()).spawn(probe) {
            self.status_probing.store(false, Ordering::SeqCst);
            return Some(Err(error.to_string()));
        }
        None
    }

    /// Returns the readiness state formatted for `aiden-feature-approvals`.
    pub fn readiness_state(&self) -> ComputerUseReadinessState {
        match self.status_snapshot() {
            None => ComputerUseReadinessState::Checking,
            Some(Ok(status)) => ComputerUseReadinessState::Loaded(status),
            Some(Err(err)) => ComputerUseReadinessState::Failed(err),
        }
    }

    fn probe_status(&self, force: bool) -> Result<ComputerUseStatus, String> {
        if !self.supported() {
            return Ok(unsupported_computer_use_status());
        }
        block_on_cu(self.status_service.status(StatusQueryOptions { force, cancel: None })).map_err(|e| e.message)
    }

    // NOTE Review-H2B: Aiden Live (`live/computer_use.rs`) drives the helper this service found,
    // under the same build checks, instead of looking for one itself.
    /// What starts the Computer Use helper (`createCuaDriverHost`).
    pub(crate) fn driver_factory(&self) -> Arc<dyn CuaDriverHostFactory> {
        Arc::clone(&self.factory) as _
    }

    /// `computerUseStatus.status()`: the service's own recent answer, or a new check. Blocks.
    pub(crate) fn current_status(&self) -> Result<ComputerUseStatus, String> {
        self.probe_status(false)
    }

    /// Forces a fresh `computerUse:status(true)` probe and updates the UI cache.
    pub fn refresh_status(&self) -> Result<ComputerUseStatus, String> {
        let res = self.probe_status(true);
        self.store_status(Some(res.clone()));
        res
    }

    /// Toggles the Computer Use beta gate through `ComputerUseSettingsCoordinator` and returns the
    /// resulting status snapshot.
    pub fn set_enabled(&self, enabled: bool) -> Result<ComputerUseStatus, String> {
        if !self.supported() && enabled {
            return Err("Computer Use is not included on this platform.".to_owned());
        }
        block_on_cu(self.settings_coordinator.set_enabled(enabled, Arc::new(|| true)))?;
        let res = self.probe_status(true);
        self.store_status(Some(res.clone()));
        res
    }

    /// Requests macOS permissions through `ComputerUseStatusService` and updates the cache.
    pub fn request_permissions(&self) -> Result<ComputerUseStatus, String> {
        if !self.supported() {
            return Ok(unsupported_computer_use_status());
        }
        let res = block_on_cu(self.status_service.request_permissions(RequestPermissionsOptions::default()))
            .map_err(|e| e.message);
        match &res {
            Ok(status) => {
                *self.permission_request_error.lock().unwrap_or_else(PoisonError::into_inner) = None;
                self.store_status(Some(Ok(status.clone())));
            }
            Err(err) => {
                *self.permission_request_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(err.clone());
            }
        }
        res
    }

    /// Last permission request error, if any.
    pub fn last_permission_request_error(&self) -> Option<String> {
        self.permission_request_error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Settings → Computer Use → Reset chat permissions (`resetComputerUseGrants`): live streams drop
    /// their grants, Computer Use already running stops, Always allow turns off and every chat asks
    /// again.
    /// `clear_always_allow` saves `computerUseAlwaysAllow: false` through the settings service.
    pub fn reset_chat_grants(
        &self,
        clear_always_allow: &(dyn Fn() -> Result<(), String> + Sync),
    ) -> Result<usize, String> {
        block_on_cu(reset_computer_use_grants_with_state(
            &GrantReset { service: self, clear_always_allow },
            &self.grant_state,
        ))
    }

    /// Writes `computerUseAlwaysAllow: false` straight to the settings store (for ports that hold
    /// no settings service).
    pub(crate) fn clear_always_allow(&self) -> Result<(), String> {
        self.write_always_allow(false)
    }

    /// Writes `computerUseAlwaysAllow` straight to the settings store.
    fn write_always_allow(&self, value: bool) -> Result<(), String> {
        self.stores
            .settings
            .update(
                |doc| {
                    if !doc.is_object() {
                        *doc = Value::Object(Object::new());
                    }
                    if let Some(root) = doc.as_object_mut() {
                        if !root.get("settings").is_some_and(Value::is_object) {
                            root.insert("settings", Value::Object(Object::new()));
                        }
                        if let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) {
                            settings.insert("computerUseAlwaysAllow", Value::Bool(value));
                        }
                    }
                    Ok(())
                },
                &|| true,
                None,
            )
            .map_err(|e| e.to_string())
            .map(drop)
    }

    /// Current Form Fill model state string (`"not-downloaded"`, `"ready"`, etc.).
    pub fn form_fill_model_state(&self) -> String {
        if let Some(override_state) =
            self.form_fill_state_override.lock().unwrap_or_else(PoisonError::into_inner).clone()
        {
            return override_state;
        }
        self.form_fill_store.status().state.as_str().to_owned()
    }

    /// Removes downloaded Form Fill model artifacts from disk.
    pub fn form_fill_remove_model(&self) -> Result<(), String> {
        if self.form_fill_state_override.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
            *self.form_fill_state_override.lock().unwrap_or_else(PoisonError::into_inner) =
                Some("not-downloaded".to_owned());
            return Ok(());
        }
        block_on_cu(self.form_fill_store.remove::<fn() -> std::future::Ready<Result<(), String>>, _>(None))
    }

    /// Closes and drops any active controller for `chat_id` (e.g. when a chat is deleted).
    pub fn close_chat(&self, chat_id: &str) {
        self.streams.streams.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id);
        if let Some(controller) = self.controllers.lock().unwrap_or_else(PoisonError::into_inner).remove(chat_id) {
            close_in_background(controller);
        }
    }

    /// Builds the turn's `computer_use` `AgentTool` for `chat_id` when the beta is on and this build
    /// can run it. Each turn gets its own generation-owned controller (`createComputerUseController`),
    /// which closes when the turn ends.
    /// `supports_images` is `runtimeSupportsImages(model)`: a text-only model gets screenshots as
    /// accessibility text instead.
    pub fn agent_tool_for_chat(self: &Arc<Self>, chat_id: &str, supports_images: bool) -> Option<Arc<dyn AgentTool>> {
        let snapshot = self.generation_gate.snapshot();
        if !self.can_ever_run() || !self.is_enabled() || !self.generation_gate.is_current(snapshot) {
            return None;
        }
        let controller = Arc::new(ComputerUseController::new(
            format!("desktop-{chat_id}-{}", STREAM_SERIAL.fetch_add(1, Ordering::SeqCst)),
            supports_images,
            Arc::clone(&self.factory) as Arc<dyn CuaDriverHostFactory>,
        ));
        let previous = self
            .controllers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(chat_id.to_owned(), Arc::clone(&controller));
        if let Some(previous) = previous {
            close_in_background(previous);
        }
        let stream = Arc::new(ComputerUseStream {
            chat_id: chat_id.to_owned(),
            snapshot,
            activation: Mutex::new(ComputerUseActivationEntry::default()),
            activated_stream_id: Mutex::new(None),
            access: OnceLock::new(),
            controller,
            controllers: Arc::clone(&self.controllers),
        });
        self.streams
            .streams
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(chat_id.to_owned(), Arc::downgrade(&stream));
        Some(Arc::new(DesktopComputerUseTool {
            service: Arc::clone(self),
            stream: Some(stream),
            parameters: computer_use_tool_parameters_schema(),
        }))
    }

    /// The `computer_use` declaration for prompt assembly outside a live turn (the system prompt
    /// lists the tools it will offer): same gate, but it owns no stream and never runs.
    pub fn declared_tool_for_chat(self: &Arc<Self>) -> Option<Arc<dyn AgentTool>> {
        if !self.can_ever_run() || !self.is_enabled() {
            return None;
        }
        Some(Arc::new(DesktopComputerUseTool {
            service: Arc::clone(self),
            stream: None,
            parameters: computer_use_tool_parameters_schema(),
        }))
    }

    /// `prepareComputerUseForQuit`: seals the setting and waits until it is safely saved.
    ///
    /// # Errors
    /// Computer Use could not be turned off durably.
    pub fn prepare_for_quit(&self) -> Result<(), String> {
        block_on_cu(self.settings_coordinator.shutdown())
    }

    /// Takes settings changes again after a quit that was cancelled.
    pub fn resume_after_cancelled_quit(&self) {
        self.settings_coordinator.resume_after_cancelled_shutdown();
    }

    /// Seals settings mutations and closes all controllers & status probes on app shutdown.
    pub fn shutdown(&self) {
        drop(block_on_cu(self.settings_coordinator.shutdown()));
        let active: Vec<Arc<ComputerUseController>> = {
            let mut guard = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
            guard.drain().map(|(_, c)| c).collect()
        };
        for controller in active {
            drop(block_on_cu(controller.close_and_settle()));
        }
        block_on_cu(self.status_service.shutdown());
    }
}

/// Gives Computer Use the runtime's lifecycle Stop (`llmClient.cancel(streamId,
/// "computer_use_disabled")`), owner-independent like every lifecycle cancel.
pub fn attach_stream_canceller(
    computer_use: &DesktopComputerUse,
    commands: &aiden_chat_orchestration::service::CommandSender,
) {
    let commands = commands.clone();
    computer_use.set_stream_canceller(Arc::new(move |stream_id: &str| {
        commands.send(aiden_generation_core::contracts::AgentCommand::Cancel {
            stream_id: stream_id.to_owned(),
            owner: crate::app::owner(),
            origin: aiden_generation_core::contracts::CancelOrigin::Lifecycle(
                aiden_protocol::GenerationCancellationOrigin::ComputerUseDisabled,
            ),
        });
    }));
}

/// [`DesktopComputerUse::reset_chat_grants`]'s ports.
struct GrantReset<'a> {
    service: &'a DesktopComputerUse,
    clear_always_allow: &'a (dyn Fn() -> Result<(), String> + Sync),
}

#[async_trait]
impl aiden_computer_use::access_gate::ComputerUseGrantResetDependencies for GrantReset<'_> {
    /// `cancelActivatedStreams: () => llmClient.cancelComputerUseGenerations()`.
    fn cancel_activated_streams(&self) {
        cancel_computer_use_generations(
            &self.service.generation_gate,
            &self.service.streams,
            &self.service.controllers,
            true,
        );
    }

    async fn clear_always_allow(&self) -> Result<(), String> {
        (self.clear_always_allow)()
    }

    async fn clear_chat_grants(&self) -> Result<usize, String> {
        clear_all_computer_use_allowed(&self.service.chats)
    }
}

/// One stream's Computer Use (`ownComputerUse` plus the access gate's per-stream state).
struct ComputerUseStream {
    chat_id: String,
    /// The generation gate's snapshot when the turn was offered `computer_use`.
    snapshot: u64,
    activation: Mutex<ComputerUseActivationEntry>,
    /// The generation stream that started using Computer Use (`activatedComputerUseStreamIds`).
    activated_stream_id: Mutex<Option<String>>,
    /// The stream's access gate (`createComputerUseAccessGate`), made on its first call.
    access: OnceLock<Arc<ComputerUseAccessGate>>,
    controller: Arc<ComputerUseController>,
    controllers: Arc<Mutex<HashMap<String, Arc<ComputerUseController>>>>,
}

impl Drop for ComputerUseStream {
    fn drop(&mut self) {
        let mut controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
        if controllers.get(&self.chat_id).is_some_and(|c| Arc::ptr_eq(c, &self.controller)) {
            controllers.remove(&self.chat_id);
        }
        drop(controllers);
        close_in_background(Arc::clone(&self.controller));
    }
}

/// The generation service's `computer_use` access hook: `authorizeComputerUseAccess` in
/// `llm-client.ts` over this chat's stream and its `ComputerUseAccessGate`.
struct DesktopComputerUseAccess {
    service: Arc<DesktopComputerUse>,
    /// The run's approval mode now (`runApproval?.mode`).
    mode: Option<ApprovalMode>,
}

#[async_trait]
impl ToolAccessGate for DesktopComputerUseAccess {
    async fn authorize(&self, call: ToolAccessCall<'_>) -> ToolAccessVerdict {
        // `if (!computerUseAccess)`: this response was never offered Computer Use.
        let Some(stream) = self.service.stream(call.chat_id) else {
            return ToolAccessVerdict::Refused("Computer Use is not enabled for this response.".to_owned());
        };
        // `activateComputerUseStream(...)`: the first call marks the stream as using Computer Use,
        // unless the beta turned off since its tools were offered.
        let activated = {
            let mut entry = stream.activation.lock().unwrap_or_else(PoisonError::into_inner);
            activate_computer_use_stream(&self.service.generation_gate, stream.snapshot, Some(&mut *entry))
        };
        if !activated {
            return ToolAccessVerdict::Refused(
                "Computer Use was turned off during this response. Ask again to use it.".to_owned(),
            );
        }
        stream
            .activated_stream_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| call.stream_id.to_owned());
        let gate = Arc::clone(stream.access.get_or_init(|| {
            Arc::new(ComputerUseAccessGate::new_with_grant_state(
                Arc::new(DesktopAccessGateDeps {
                    service: Arc::clone(&self.service),
                    chat_id: call.chat_id.to_owned(),
                    cards: Arc::clone(&call.cards),
                    signal: call.signal.clone(),
                }),
                Arc::clone(&self.service.grant_state),
            ))
        }));
        // The run's abort reaches the card and the status probe.
        let token = CancellationToken::new();
        if call.signal.is_cancelled() {
            token.cancel();
        }
        let linked = {
            let token = token.clone();
            let signal = call.signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                token.cancel();
            })
        };
        let _unlink = AbortOnDrop(linked);
        match gate.authorize(call.tool_call_id, Some(token), self.mode).await {
            ComputerUseAccessDecision::Allowed => ToolAccessVerdict::Allowed,
            ComputerUseAccessDecision::Refused { reason } => ToolAccessVerdict::Refused(reason),
        }
    }
}

/// `createComputerUseAccessGate({...})`'s ports for one chat's stream.
struct DesktopAccessGateDeps {
    service: Arc<DesktopComputerUse>,
    chat_id: String,
    cards: Arc<dyn ToolAccessCards>,
    /// The run's abort signal (the card waits on it).
    signal: CancelSignal,
}

impl DesktopAccessGateDeps {
    fn changed(&self) {
        let _ = self.service.ui.try_send(UiEvent::App(AppEvent::ComputerUseChanged));
    }
}

#[async_trait]
impl ComputerUseAccessGateDependencies for DesktopAccessGateDeps {
    /// `(await configStore.getSettings()).computerUseAlwaysAllow === true ||
    /// (await chatStore.get(params.chatId))?.computerUseAllowed === true`.
    async fn read_grant(&self) -> Result<bool, String> {
        let always = self
            .service
            .stores
            .settings
            .load()
            .map_err(|e| e.to_string())?
            .get("settings")
            .and_then(|s| s.get("computerUseAlwaysAllow"))
            .and_then(Value::as_bool)
            == Some(true);
        if always {
            return Ok(true);
        }
        let chat = self.service.chats.get(&self.chat_id).map_err(|e| e.to_string())?;
        Ok(chat.and_then(|chat| chat.get("computerUseAllowed").and_then(Value::as_bool)) == Some(true))
    }

    /// `computerUseStatus.status(statusOptions)`.
    async fn status(&self, force: bool, cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String> {
        self.service.gate_status(force, cancel).await
    }

    /// `approvals.request({ toolName: COMPUTER_USE_TOOL_NAME, summary: COMPUTER_USE_ACCESS_SUMMARY,
    /// details: { kind: COMPUTER_USE_ACCESS_APPROVAL_KIND }, scopes: COMPUTER_USE_ACCESS_SCOPES })`.
    async fn request_access(&self, tool_call_id: &str, _cancel: Option<CancellationToken>) -> AccessPromptOutcome {
        use aiden_approvals::coordinator::ApprovalOutcome as Gate;
        use aiden_generation_core::contracts::ApprovalOutcome as Card;
        let ask = ApprovalAsk {
            summary: aiden_computer_use::access_gate::COMPUTER_USE_ACCESS_SUMMARY.to_owned(),
            details: Some(aiden_json::json!({
                "kind": aiden_computer_use::contract::COMPUTER_USE_ACCESS_APPROVAL_KIND
            })),
            scopes: Some(aiden_computer_use::contract::COMPUTER_USE_ACCESS_SCOPES.to_vec()),
            rule_target: None,
        };
        let (outcome, scope) = self
            .cards
            .request(
                tool_call_id,
                COMPUTER_USE_TOOL_NAME,
                "Aiden needs your permission to use Computer Use",
                ask,
                &self.signal,
            )
            .await;
        let outcome = match outcome {
            Card::Allowed => Gate::Allowed,
            Card::Denied => Gate::Denied,
            Card::Cancelled => Gate::Cancelled,
            Card::Detached => Gate::Detached,
            Card::Unavailable => Gate::Unavailable,
        };
        // `takeDecisionPayload(...)?.scope` only for an allow.
        AccessPromptOutcome { outcome, scope: scope.filter(|_| outcome == Gate::Allowed) }
    }

    /// `chatStore.setComputerUseAllowed(params.chatId, true)`.
    async fn grant_chat(&self) -> Result<(), String> {
        self.service.chats.set_computer_use_allowed(&self.chat_id, true).map(drop).map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// `configStore.setSettings({ computerUseAlwaysAllow: true })`.
    async fn grant_always(&self) -> Result<(), String> {
        self.service.write_always_allow(true)?;
        self.changed();
        Ok(())
    }

    /// `chatStore.setComputerUsePendingContinue(params.chatId, pending)`.
    async fn set_pending_continue(&self, pending: bool) -> Result<(), String> {
        self.service
            .chats
            .set_computer_use_pending_continue(&self.chat_id, pending)
            .map(drop)
            .map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// `active.get(streamId)?.cancellationOrigin ?? initialization.cancellationOrigin`.
    fn cancellation_origin(&self) -> Option<String> {
        let origin = self.cards.cancellation_origin()?;
        aiden_json::to_value(&origin).ok().and_then(|v| v.as_str().map(str::to_owned))
    }

    /// `logger.warn("pi", message, error)`.
    fn warn(&self, message: &str, error: &str) {
        eprintln!("[pi] {message} {error}");
    }
}

/// Closes a controller off the caller's thread (its driver host may take a moment to settle).
fn close_in_background(controller: Arc<ComputerUseController>) {
    drop(std::thread::Builder::new().name("computer-use-close".to_owned()).spawn(move || {
        drop(block_on_cu(controller.close_and_settle()));
    }));
}

struct DesktopComputerUseTool {
    service: Arc<DesktopComputerUse>,
    /// The turn's stream; `None` for a declaration that never runs.
    stream: Option<Arc<ComputerUseStream>>,
    parameters: Value,
}

#[async_trait]
impl AgentTool for DesktopComputerUseTool {
    fn name(&self) -> &str {
        COMPUTER_USE_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Computer Use"
    }

    fn description(&self) -> &str {
        COMPUTER_USE_TOOL_DESCRIPTION
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn execution_mode(&self) -> Option<ExecutionMode> {
        Some(ExecutionMode::Sequential)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if !self.service.supported() || !self.service.is_enabled() {
            return Err(ToolFailure("Computer Use is disabled.".to_owned()));
        }
        let Some(stream) = &self.stream else {
            return Err(ToolFailure("Computer Use is not enabled for this response.".to_owned()));
        };
        let controller = Arc::clone(&stream.controller);
        let token = CancellationToken::new();
        // The run's abort reaches the driver call (`controller.execute(..., signal)`).
        let linked = {
            let token = token.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                cancel.cancelled().await;
                token.cancel();
            })
        };
        let _unlink = AbortOnDrop(linked);
        let value = Value::Object(arguments);
        // Once the chat-level `computer-use-access` gate has admitted this call, authorize any
        // controller action grant before executing.
        if let Some(approval) =
            controller.approval_for(&value, Some(token.clone())).await.map_err(|e| ToolFailure(e.to_string()))?
        {
            controller.authorize(tool_call_id, &value, &approval).map_err(|e| ToolFailure(e.to_string()))?;
        }
        match controller.execute(tool_call_id, &value, Some(token)).await {
            Ok(result) => {
                let content = result
                    .content
                    .into_iter()
                    .map(|block| match block {
                        ToolContentBlock::Text { text } => Content::text(text),
                        ToolContentBlock::Image { data, mime_type } => Content::Image(ImageContent { data, mime_type }),
                    })
                    .collect();
                Ok(AgentToolResult { content, ..AgentToolResult::default() })
            }
            Err(err) => {
                if err.code() == Some("permission_required") {
                    drop(self.service.chats.set_computer_use_pending_continue(&stream.chat_id, true));
                    self.service.status_service.invalidate();
                    self.service.store_status(None);
                    let _ = self.service.ui.try_send(UiEvent::App(AppEvent::ComputerUseChanged));
                }
                Err(ToolFailure(err.to_string()))
            }
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Real `SettingsEffects` hook for `SettingsService` so turning off `computerUseAlwaysAllow`
/// revokes live grants as TS `revokeComputerUseGrants` does.
#[derive(Default)]
pub struct DesktopSettingsEffects {
    grant_state: Option<Arc<ComputerUseGrantState>>,
}

impl DesktopSettingsEffects {
    /// Creates an effects hook wired to one app's [`ComputerUseGrantState`].
    #[must_use]
    pub fn with_grant_state(grant_state: Arc<ComputerUseGrantState>) -> Self {
        Self { grant_state: Some(grant_state) }
    }
}

impl SettingsEffects for DesktopSettingsEffects {
    /// `revokeComputerUseGrants()`: Always allow turned off, so live streams drop the grants they
    /// hold and re-read the stored ones (each chat's own grant stays).
    fn revoke_computer_use_grants(&self) {
        if let Some(state) = &self.grant_state {
            state.revoke();
        } else {
            aiden_computer_use::access_gate::revoke_computer_use_grants();
        }
    }

    fn approval_mode_changed(&self, mode: &str) {
        let props = aiden_json::json!({ "mode": mode, "scope": "global" });
        aiden_analytics::report::report_analytics_event("approval_mode_changed", props.as_object());
    }

    /// `stopAllPiCacheWarmers()`: cache warming was turned off, so nothing refreshes after this.
    fn stop_cache_warmers(&self) {
        aiden_agent_runtime::cache_warming::stop_all_pi_cache_warmers();
    }
}

impl crate::app::App {
    /// True when the active chat paused on missing Computer Use permissions and should show the
    /// `ComputerUseContinueCallout` above the composer.
    /// `chat-pane.tsx` `showComputerUseContinue`: Computer Use is on (`computerUseGloballyEnabled`),
    /// the chat's marker is set and no card, question or generation is on screen. The marker lives
    /// on the chat payload, not its index metadata, so it is read from the chat itself.
    pub(crate) fn computer_use_pending_continue_open(&self) -> bool {
        let Some(chat_id) = self.open_chat_id() else {
            return false;
        };
        let computer_use = &self.services.computer_use;
        if !computer_use.supported() || !computer_use.is_enabled() {
            return false;
        }
        if self.approvals.pending.is_some()
            || self.turns.live.contains_key(chat_id)
            || self.turns.pending_questions.contains_key(chat_id)
        {
            return false;
        }
        self.services
            .chats
            .get_with_image_references(chat_id)
            .ok()
            .flatten()
            .and_then(|chat| chat.get("computerUsePendingContinue").and_then(Value::as_bool))
            == Some(true)
    }

    /// Clears `computerUsePendingContinue` and sends the standard continuation prompt.
    pub(crate) fn continue_computer_use_chat(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        drop(self.services.chats.set_computer_use_pending_continue(&chat_id, false));
        if let Err(err) =
            self.send_message_with_skill(aiden_computer_use::contract::COMPUTER_USE_CONTINUE_PROMPT, Vec::new(), None)
        {
            self.toast_error_now(&err, None);
        }
        self.sync();
    }

    /// Dismisses the `ComputerUseContinueCallout` for the active chat.
    pub(crate) fn dismiss_computer_use_continue(&mut self) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            drop(self.services.chats.set_computer_use_pending_continue(&chat_id, false));
            self.sync();
        }
    }
}

#[cfg(test)]
mod tests {
    //! The production launch path with fake helper executables: never the real helper, the real
    //! screen or a macOS permission prompt.

    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::time::Duration;

    use aiden_computer_use::host::{BridgeLaunchRequest, BridgePairLauncher};
    use aiden_computer_use::process_launcher::ProcessBridgePairLauncher;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// A broker that records its arguments and runs until SIGTERM.
    const BROKER: &str = r#"printf '%s\n' "$@" > "$(dirname "$2")/broker.args"
trap 'exit 0' TERM
while [ -e "$0" ]; do sleep 0.05; done"#;

    fn launcher(dir: &Path, bridge_body: &str) -> ProcessBridgePairLauncher {
        let bridge = script(dir, "bridge", bridge_body);
        let broker = script(dir, "broker", BROKER);
        ProcessBridgePairLauncher::with_direct_broker(
            aiden_computer_use::binary::CuaDriverInvocation { command: bridge, prefix_args: Vec::new() },
            Arc::new(ForkBridgeSpawner),
            aiden_computer_use::binary::CuaDriverInvocation { command: broker, prefix_args: Vec::new() },
        )
    }

    fn request(dir: &Path) -> BridgeLaunchRequest {
        let lease_dir = dir.join("acu-lease");
        std::fs::create_dir(&lease_dir).unwrap();
        BridgeLaunchRequest {
            env: [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into_iter().collect(),
            control_socket_path: lease_dir.join("control.sock"),
            lease_socket_path: lease_dir.join("lease.sock"),
            lease_dir,
            broker_app_path: dir.join("CuaDriver.app"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_bridge_gets_its_caller_channel_at_fd_3_and_readiness_at_fd_4_then_speaks_mcp_on_stdio() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = launcher(
            dir.path(),
            r#"[ "$1" = "--bridge" ] || exit 9
[ -S /dev/fd/3 ] || exit 3
[ -p /dev/fd/4 ] || exit 4
printf '{"type":"ready","protocolVersion":2}\n' >&4
exec 4>&-
while IFS= read -r line; do printf '%s\n' "$line"; done"#,
        );
        let req = request(dir.path());
        let lease_dir = req.lease_dir.clone();
        let pair = launcher.launch(req, CancellationToken::new()).await.unwrap();
        pair.wait_ready(CancellationToken::new()).await.unwrap();
        let (reader, mut writer) = pair.take_streams().unwrap();
        writer.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1}\n").await.unwrap();
        writer.flush().await.unwrap();
        let mut line = String::new();
        BufReader::new(reader).read_line(&mut line).await.unwrap();
        assert_eq!(line, "{\"jsonrpc\":\"2.0\",\"id\":1}\n");
        // The broker starts beside the bridge (`open -n -g` in the app), not before its readiness:
        // the fake broker records its argv once its shell runs.
        let args_path = lease_dir.join("broker.args");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !std::fs::read_to_string(&args_path).is_ok_and(|args| args.ends_with("lease.sock\n")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the broker started with its arguments");
        let args = std::fs::read_to_string(&args_path).unwrap();
        assert_eq!(
            args,
            format!(
                "--control-socket\n{}\n--launch-lease-socket\n{}\n",
                lease_dir.join("control.sock").display(),
                lease_dir.join("lease.sock").display()
            )
        );
        assert!(!pair.exit_confirmed());
        pair.terminate().await;
        assert!(pair.exit_confirmed());
        tokio::time::timeout(Duration::from_secs(2), pair.wait_broker_exit()).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bridge_that_exits_before_readiness_fails_startup() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = launcher(dir.path(), "echo 'bridge could not authenticate Aiden' >&2\nexit 4");
        let pair = launcher.launch(request(dir.path()), CancellationToken::new()).await.unwrap();
        let err = pair.wait_ready(CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.code, "bridge_closed");
        assert!(err.retryable);
        pair.terminate().await;
        assert!(pair.exit_confirmed());
        assert!(pair.diagnostics().contains("bridge could not authenticate Aiden"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn readiness_with_extra_authority_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = launcher(
            dir.path(),
            r#"printf '{"type":"ready","protocolVersion":2,"driverPid":9}\n' >&4
sleep 5"#,
        );
        let pair = launcher.launch(request(dir.path()), CancellationToken::new()).await.unwrap();
        let err = pair.wait_ready(CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.code, "bridge_invalid");
        assert_eq!(err.message, "Computer Use returned invalid startup data.");
        pair.terminate().await;
        assert!(pair.exit_confirmed());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_startup_stops_waiting_for_readiness() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = launcher(dir.path(), "sleep 5");
        let pair = launcher.launch(request(dir.path()), CancellationToken::new()).await.unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = pair.wait_ready(cancel).await.unwrap_err();
        assert_eq!(err.code, "cancelled");
        pair.terminate().await;
        assert!(pair.exit_confirmed());
    }

    fn factory(build: ComputerUseBuild) -> ProductionOrTestFactory {
        ProductionOrTestFactory {
            platform: Platform::MacOs,
            override_factory: Arc::new(Mutex::new(None)),
            build,
            base_env: Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_development_build_looks_for_the_vendored_helper_in_its_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let err = factory(ComputerUseBuild {
            is_packaged: false,
            resources_path: dir.path().join("unused"),
            app_path: dir.path().to_path_buf(),
        })
        .create_host(CancellationToken::new())
        .await
        .err()
        .unwrap();
        assert_eq!(err.code, "driver_missing");
        assert_eq!(err.message, "The pinned Computer Use helper has not been built. Run npm run computer-use:vendor.");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_packaged_build_looks_for_the_helper_inside_its_app_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("Aiden.app").join("Contents");
        // A helper next to the development path must not count for a packaged build.
        std::fs::create_dir_all(dir.path().join("build/computer-use/CuaDriver.app")).unwrap();
        let err = factory(ComputerUseBuild {
            is_packaged: true,
            resources_path: contents.join("Resources"),
            app_path: dir.path().to_path_buf(),
        })
        .create_host(CancellationToken::new())
        .await
        .err()
        .unwrap();
        assert_eq!(err.code, "driver_missing");
        assert_eq!(err.message, "The packaged Aiden Computer Use helper is missing or invalid.");
        // `Contents/Helpers/CuaDriver.app` with a broker but no driver executable.
        let helper = contents.join("Helpers/CuaDriver.app/Contents/MacOS");
        std::fs::create_dir_all(&helper).unwrap();
        script(&helper, "aiden-cua-broker", "exit 0");
        let err = factory(ComputerUseBuild {
            is_packaged: true,
            resources_path: contents.join("Resources"),
            app_path: dir.path().to_path_buf(),
        })
        .create_host(CancellationToken::new())
        .await
        .err()
        .unwrap();
        assert_eq!(err.code, "driver_missing");
        assert_eq!(err.message, "The pinned cua-driver executable is missing or invalid.");
    }

    #[test]
    fn the_current_build_resolves_its_bundle_resources_and_checkout() {
        let build = ComputerUseBuild::current(Platform::MacOs);
        // A test binary is never a packaged release inside an app bundle.
        assert!(!build.is_packaged);
        assert!(build.app_path.join("rust").join("apps").join("aiden-desktop").is_dir());
    }
}
