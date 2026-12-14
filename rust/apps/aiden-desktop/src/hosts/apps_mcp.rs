//! Settings → Connections → Apps using Aiden: the desktop's Aiden MCP server
//! (`aiden-remote-service-main.ts`'s `mcp` runtime + `aiden-feature-scheduled::mcp_apps_page`).
//!
//! The server, its settings and its apps live in the Remote state registry (`aiden-remote-v1.json`,
//! owner-only, credentials only as salted digests), as TS keeps them in `AidenRemoteStateRegistry`.
//! Its tools run over the same chat, stream and workspace services a paired phone uses, so a
//! Supervised app's turns follow the workspace's approval mode and wait for approvals here.
//! NOTE R-sched: split out of hosts/scheduled.rs so storage, Apps using Aiden and schedules have separate owners.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::Platform;
use aiden_feature_scheduled::mcp_apps_page::{McpAppsPage, McpAppsPageHost};
use aiden_mcp_server::tools::{AcquireAuthorization, HostName, RecordProvenance, ServicesProvider};
use aiden_mcp_server::{
    AIDEN_MCP_DEVELOPMENT_PORT, AIDEN_MCP_PRODUCTION_PORT, AidenMcpAccessLevel, AidenMcpHost, AidenMcpHostOptions,
    AidenMcpProvenanceLog, AidenMcpServerStatus, AidenMcpServices, AidenMcpToolDependencies, AidenMcpToolRunner,
    IssuedAidenMcpApp, McpError, RegistryMcpStateStore, RemoteMcpServices, RevokeDevice,
};
use aiden_remote_host::state::STATE_FILE;

use crate::app::App;
use crate::remote_access::DesktopRemoteHost;

/// `hostPlatformCapabilities().mcpServer`: macOS and Linux.
pub(crate) fn mcp_server_supported() -> bool {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    aiden_profile::host_platform_capabilities(platform, std::env::consts::ARCH).mcp_server
}

/// The desktop's Apps using Aiden state: the page and the lazily built MCP host.
pub(crate) struct DesktopMcpApps {
    pub(crate) page: McpAppsPage,
    pub(crate) host: Option<Arc<AidenMcpHost>>,
    user_data: PathBuf,
}

impl DesktopMcpApps {
    /// Touches neither disk nor network: the host is built at start (only for a profile that
    /// already has a Remote state file) or when the person first turns the server on.
    pub(crate) fn new(user_data: &Path, platform: Platform) -> Self {
        let computer = if platform == Platform::MacOs { "Mac" } else { "computer" };
        let supported = mcp_server_supported();
        let mut page = McpAppsPage::new(supported, computer);
        page.status = Some(off_status(supported));
        Self { page, host: None, user_data: user_data.to_path_buf() }
    }
}

fn off_status(supported: bool) -> AidenMcpServerStatus {
    AidenMcpServerStatus { supported, enabled: false, running: false, port: None, url: None, problem: None }
}

/// `runtimeProfile.id === "development" ? AIDEN_MCP_DEVELOPMENT_PORT : AIDEN_MCP_PRODUCTION_PORT`.
fn default_port(app: &App) -> u16 {
    if aiden_profile::is_development_runtime(&app.env.env_snapshot, !cfg!(debug_assertions)) {
        AIDEN_MCP_DEVELOPMENT_PORT
    } else {
        AIDEN_MCP_PRODUCTION_PORT
    }
}

/// `createRuntime`'s `mcpTools` + `mcp`.
fn build_host(
    remote: &DesktopRemoteHost,
    runtime: &tokio::runtime::Runtime,
    user_data: &Path,
    default_port: u16,
) -> Result<Arc<AidenMcpHost>, String> {
    let parts = remote.mcp_parts(runtime)?;
    let registry = parts.registry;
    let provenance = Arc::new(AidenMcpProvenanceLog::open(user_data));

    // `services`: the Remote workspace API for this instance; a missing one is an internal
    // failure (`throw new Error("Aiden's chat services are unavailable.")`), redacted for the app.
    let services: ServicesProvider = {
        let builder = parts.workspace_api.clone();
        let registry = Arc::clone(&registry);
        Arc::new(move || {
            let builder = builder.clone();
            let registry = Arc::clone(&registry);
            Box::pin(async move {
                let builder = builder.ok_or(McpError::Internal)?;
                let instance_id = registry.snapshot().await.map_err(|_| McpError::Internal)?.instance_id;
                let api = builder(instance_id).await.map_err(|_| McpError::Internal)?;
                let services = RemoteMcpServices::from_api(&api).ok_or(McpError::Internal)?;
                Ok(Arc::new(services) as Arc<dyn AidenMcpServices>)
            })
        })
    };
    // `state.acquireDeviceAuthorization(appId, tracksMutationDrain)`.
    let acquire_authorization: AcquireAuthorization = {
        let registry = Arc::clone(&registry);
        Arc::new(move |app_id: &str, tracks: bool| {
            let authorization =
                registry.acquire_device_authorization(app_id, tracks).map_err(|error| error.to_string())?;
            Ok(Box::new(move || {
                let mut authorization = authorization;
                authorization.release();
            }) as Box<dyn FnOnce() + Send>)
        })
    };
    let record_provenance: RecordProvenance = {
        let provenance = Arc::clone(&provenance);
        Arc::new(move |chat_id, entry| {
            let provenance = Arc::clone(&provenance);
            Box::pin(async move {
                if let Err(error) = provenance.record(&chat_id, entry).await {
                    eprintln!("Aiden MCP could not record a chat's provenance: {error}");
                }
            })
        })
    };
    // `hostName: async () => (await state.snapshot()).displayName`.
    let host_name: HostName = {
        let registry = Arc::clone(&registry);
        Arc::new(move || {
            let registry = Arc::clone(&registry);
            Box::pin(async move { registry.snapshot().await.map(|doc| doc.display_name).unwrap_or_default() })
        })
    };
    let tools = Arc::new(AidenMcpToolRunner::new(AidenMcpToolDependencies {
        services,
        acquire_authorization,
        record_provenance: Some(record_provenance),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        host_name,
        now: None,
        limits: None,
        analytics: None,
    }));
    // `revokeDevice: (appId) => revokeDevice(appId, "when-available")`: the runtime revocation
    // (streams stop, pending approvals are denied) once an API was served.
    let revoke: RevokeDevice = {
        let registry = Arc::clone(&registry);
        let runtime = parts.runtime.clone();
        Arc::new(move |device_id: String| {
            let registry = Arc::clone(&registry);
            let runtime = runtime.clone();
            Box::pin(async move {
                match runtime {
                    Some(runtime) => runtime.revoke_device(&registry, &device_id).await,
                    None => registry.revoke_device(&device_id).await.map_err(|error| error.to_string()),
                }
            })
        })
    };
    let host = Arc::new(AidenMcpHost::new(AidenMcpHostOptions {
        state: Arc::new(RegistryMcpStateStore { registry, revoke }),
        tools,
        supported: mcp_server_supported(),
        default_port,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        // Category-only diagnostics: never a credential, app name, chat or path.
        log: None,
        analytics: None,
    }));
    remote.set_mcp_host(Arc::clone(&host));
    Ok(host)
}

/// The host, built on first use.
fn ensure_host(app: &mut App) -> Result<Arc<AidenMcpHost>, String> {
    if let Some(host) = &app.scheduled.mcp.host {
        return Ok(Arc::clone(host));
    }
    let port = default_port(app);
    let runtime = &app.services.background.as_ref().ok_or_else(|| "Aiden is still starting.".to_owned())?.runtime;
    let host = build_host(&app.services.remote, runtime, &app.scheduled.mcp.user_data, port)?;
    app.scheduled.mcp.host = Some(Arc::clone(&host));
    Ok(host)
}

/// NOTE R-sched-B: `initializeAidenRemoteService`'s `runtime.mcp.initialize()`, from
/// `App::start` once the Remote runtime is attached. The server is off by default: a profile
/// with no Remote state file stays untouched, and the listener starts only when it was left on.
pub(crate) fn start(app: &mut App, runtime: &tokio::runtime::Runtime) {
    if !app.scheduled.mcp.page.supported || !app.scheduled.mcp.user_data.join(STATE_FILE).exists() {
        return;
    }
    let port = default_port(app);
    match build_host(&app.services.remote, runtime, &app.scheduled.mcp.user_data, port) {
        Ok(host) => {
            let status = runtime.block_on(Box::pin(host.initialize()));
            let apps = runtime.block_on(Box::pin(host.list_apps()));
            let page = &mut app.scheduled.mcp.page;
            page.status = Some(status);
            set_apps(page, apps);
            app.scheduled.mcp.host = Some(host);
        }
        Err(error) => eprintln!("Aiden MCP could not start: {error}"),
    }
}

fn set_apps(page: &mut McpAppsPage, apps: Result<Vec<aiden_mcp_server::AidenMcpAppProjection>, String>) {
    match apps {
        // `remote:mcpListApps` leaves revoked apps out and orders newest first.
        Ok(apps) => {
            let mut live: Vec<_> = apps.into_iter().filter(|app| app.revoked_at.is_none()).collect();
            live.sort_by_key(|entry| std::cmp::Reverse(entry.created_at));
            page.apps = live;
            page.apps_error = false;
        }
        Err(_) => page.apps_error = true,
    }
}

fn block_on<T>(app: &App, future: impl std::future::Future<Output = T>) -> Result<T, String> {
    let runtime = &app.services.background.as_ref().ok_or_else(|| "Aiden is still starting.".to_owned())?.runtime;
    // Boxed: the MCP host's futures are large in debug builds and would overflow a 2 MB UI/test stack.
    Ok(runtime.block_on(Box::pin(future)))
}

impl McpAppsPageHost for App {
    fn mcp_apps_page(&self) -> &McpAppsPage {
        &self.scheduled.mcp.page
    }

    fn mcp_apps_page_mut(&mut self) -> &mut McpAppsPage {
        &mut self.scheduled.mcp.page
    }

    fn mcp_apps_refresh(&mut self) {
        let Some(host) = self.scheduled.mcp.host.clone() else {
            // No state file yet: the server was never turned on.
            let supported = self.scheduled.mcp.page.supported;
            self.scheduled.mcp.page.status = Some(off_status(supported));
            return;
        };
        let Ok((status, apps)) = block_on(self, async { (host.status().await, host.list_apps().await) }) else {
            return;
        };
        let page = &mut self.scheduled.mcp.page;
        page.status = Some(status);
        set_apps(page, apps);
    }

    fn mcp_apps_set_enabled(&mut self, enabled: bool) -> Result<AidenMcpServerStatus, String> {
        let host = ensure_host(self)?;
        let status = block_on(self, host.set_enabled(enabled))??;
        if let Ok(apps) = block_on(self, host.list_apps()) {
            set_apps(&mut self.scheduled.mcp.page, apps);
        }
        Ok(status)
    }

    fn mcp_apps_issue(&mut self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String> {
        let access_str = match access {
            AidenMcpAccessLevel::Read => "read",
            AidenMcpAccessLevel::Supervised => "supervised",
        };
        let parsed = aiden_mcp_server::parse_aiden_mcp_app_input(&serde_json::json!({
            "name": name,
            "access": access_str,
        }))?;
        let host = ensure_host(self)?;
        block_on(self, host.issue_app(&parsed.name, parsed.access))?
    }

    fn mcp_apps_revoke(&mut self, app_id: &str) -> Result<bool, String> {
        aiden_mcp_server::validate_aiden_mcp_app_id(app_id)?;
        let host = ensure_host(self)?;
        block_on(self, host.revoke_app(app_id))?
    }

    fn mcp_apps_now_ms(&self) -> i64 {
        self.env.clock.now_ms()
    }

    fn mcp_apps_toast_error(&mut self, message: &str) {
        self.toast_error_now(message, None);
    }
}
