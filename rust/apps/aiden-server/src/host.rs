//! Opening a profile as a Remote host: refuse when Electron or another Rust process owns it,
//! take the lease, load the TLS identity and state registry, wire chats, turns, models,
//! workspaces and usage, and serve the router on the LAN listener.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::{GenerationService, ServiceDeps, open_rule_book};
use aiden_chats::store::{ChatStore, ChatStoreOptions};
use aiden_compaction::ProviderRetry;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock, IdSource};
use aiden_profile::{HostProbe, LeaseError, LockOwner, ProfileLease, RuntimeProfileId};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::state::{
    DataStoreStateStorage, StateDependencies, StateRegistry, SystemStateDependencies, create_default_state,
};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_server::chats::{ChatService, ChatServiceDeps, TurnRunner};
use aiden_remote_server::router::{RequestLog, Router, RouterDeps};
use aiden_remote_server::server::{BindMode, ListenerOptions, RunningServer, TlsConfigCell};
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentity, TlsIdentityOptions, load_or_create_tls_identity};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::catalog::{Models, Workspaces};
use crate::runtime::{
    AskPolicy, Limits, PiRuntime, Prompt, ProviderBook, ServerMemoryFacts, ServerUsageRecorder, Sessions,
    WorkspaceTools,
};
use crate::turns::{TurnBook, Turns};

/// `<userData>/aiden-remote-identity`.
pub const IDENTITY_DIR: &str = "aiden-remote-identity";

/// Why a profile cannot be served.
#[derive(Debug, thiserror::Error)]
pub enum HostOpenError {
    /// Electron (`ProcessSingleton`) has the profile open.
    #[error(
        "Aiden Agent (pid {pid}) is using this profile. Quit it first, or run aiden-server with another --profile-dir."
    )]
    DesktopRunning {
        /// The live owner.
        pid: u32,
    },
    /// Another Rust process holds the lease.
    #[error("Another Aiden process (aiden-desktop or aiden-server) is using this profile.")]
    LeaseHeld,
    /// Anything else, with a safe message.
    #[error("{0}")]
    Failed(String),
}

/// What [`Host::open`] needs.
#[derive(Clone)]
pub struct HostOptions {
    /// Electron's userData.
    pub user_data: PathBuf,
    /// The portable root (`~/.aiden`).
    pub config_dir: PathBuf,
    /// The home directory.
    pub home: PathBuf,
    /// Which profile.
    pub profile: RuntimeProfileId,
    /// Wall clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// Randomness.
    pub random: Arc<dyn RandomSource>,
    /// Credential derivation and randomness for the registry (`None`: scrypt on the blocking pool).
    pub state_deps: Option<Arc<dyn StateDependencies>>,
    /// The `SingletonLock` probe.
    pub host_probe: Arc<dyn HostProbe>,
    /// The LAN name phones use (`<name>.local`).
    pub endpoint_host: String,
    /// Every name the certificate must cover.
    pub certificate_hostnames: Vec<String>,
    /// The computer name for a new state document.
    pub computer_name: String,
    /// `appVersion`.
    pub app_version: String,
    /// What `run_command` children see.
    pub child_env: Vec<(String, String)>,
    /// SSE timing.
    pub sse: SseTiming,
    /// Request log sink.
    pub log: Arc<dyn Fn(&RequestLog) + Send + Sync>,
    /// The clock the TLS identity is issued and renewed against (`None`: `clock`; TS
    /// `identityNow`).
    pub identity_clock: Option<Arc<dyn Clock>>,
    /// How often a running listener reloads the identity (TS `TLS_REFRESH_INTERVAL_MS`).
    pub tls_refresh_interval: Duration,
    /// The fresh-profile candidates (`None`: the profile's range; TS `portCandidates`).
    pub port_candidates: Option<Vec<u32>>,
}

/// TS `TLS_REFRESH_INTERVAL_MS`: a listener reloads its identity daily so the leaf renews
/// inside its 7-day window without a restart.
pub const TLS_REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The log entry for a failed identity reload: a fixed code, never the path or the error text.
fn tls_refresh_failed() -> RequestLog {
    RequestLog {
        request_id: String::new(),
        route: "tls_refresh",
        method: "INTERNAL".to_owned(),
        route_path: None,
        status: 500,
        latency_ms: 0,
        device_id_suffix: None,
        error_code: Some("remote_tls_refresh_failed".to_owned()),
    }
}

/// The request log line: route category, status class, latency and error code only.
pub fn log_line(entry: &RequestLog) -> String {
    let class = format!("{}xx", entry.status / 100);
    match &entry.error_code {
        Some(code) => format!("{} {class} {}ms {code}", entry.route, entry.latency_ms),
        None => format!("{} {class} {}ms", entry.route, entry.latency_ms),
    }
}

/// An open profile, ready to serve.
pub struct Host {
    /// The request handler.
    pub router: Arc<Router>,
    /// Devices.
    pub registry: Arc<StateRegistry>,
    /// Pairing windows.
    pub pairing: Arc<PairingService>,
    /// Chats.
    pub chats: Arc<ChatService>,
    /// The turn runner the chat service starts phone turns through.
    pub turns: Arc<Turns>,
    /// Run streams.
    pub streams: StreamService,
    /// Durable Pi runtime effect store (`rust-runs/pi-runtime-effects.json`).
    pub effects: Arc<aiden_agent_runtime::effects::EffectStore>,
    /// The TLS identity the profile opened with (the server pin and CA never change on renewal).
    pub tls: TlsIdentity,
    /// The identity being served, refreshed by a running listener.
    current_tls: Arc<Mutex<TlsIdentity>>,
    /// Options it was opened with.
    pub options: HostOptions,
    /// Closes every stream and connection.
    pub shutdown: CancellationToken,
    _lease: ProfileLease,
}

/// Refuses a profile Electron has open (a live `SingletonLock` naming another process).
pub fn refuse_if_desktop_running(user_data: &Path, probe: &dyn HostProbe) -> Result<(), HostOpenError> {
    match aiden_profile::probe(user_data, probe) {
        Ok(LockOwner::Live { pid }) if pid != probe.pid() => Err(HostOpenError::DesktopRunning { pid }),
        _ => Ok(()),
    }
}

fn failed(error: impl std::fmt::Display) -> HostOpenError {
    HostOpenError::Failed(error.to_string())
}

impl Host {
    /// Opens the profile. Runs on a tokio runtime.
    pub async fn open(options: HostOptions) -> Result<Self, HostOpenError> {
        refuse_if_desktop_running(&options.user_data, options.host_probe.as_ref())?;
        let lease = ProfileLease::acquire(&options.user_data).map_err(|error| match error {
            LeaseError::Held => HostOpenError::LeaseHeld,
            LeaseError::Io(error) => failed(error),
        })?;
        // Electron may have started between the probe and the lease.
        refuse_if_desktop_running(&options.user_data, options.host_probe.as_ref())?;

        let clock = Arc::clone(&options.clock);
        let ids = Arc::clone(&options.ids);
        let roots = ConfigRoots {
            portable: options.config_dir.clone(),
            user_data: options.user_data.clone(),
            home: options.home.clone(),
        };
        let hooks = StoreHooks { clock: Some(clock.clone()), ids: Some(ids.clone()), ..StoreHooks::default() };
        let stores = Arc::new(PortableConfigStores::new(roots, hooks));
        // Electron creates `chats/` at startup; a profile the server opens first may lack it.
        std::fs::create_dir_all(options.user_data.join("chats")).map_err(failed)?;
        let store = Arc::new(ChatStore::new(
            options.user_data.join("chats"),
            ChatStoreOptions { clock: Some(clock.clone()), ids: Some(ids.clone()), ..ChatStoreOptions::default() },
        ));

        let random = Arc::clone(&options.random);
        let default_port = aiden_remote_host::lan_ports::default_lan_port(options.profile);
        let default = create_default_state(
            &mut |size| random.bytes(size).unwrap_or_else(|_| vec![0; size]),
            Some(&options.computer_name),
            Some(default_port),
        )
        .map_err(|e| failed(e.to_string()))?;
        let storage = Arc::new(DataStoreStateStorage::production(&options.user_data, &default, &options.computer_name));
        let state_deps: Arc<dyn StateDependencies> = options.state_deps.clone().unwrap_or_else(|| {
            Arc::new(SystemStateDependencies { clock: clock.clone(), random: Arc::clone(&options.random) })
        });
        let registry =
            Arc::new(StateRegistry::new(storage, state_deps, Arc::new(aiden_remote_server::devices::NoBots)));
        let document = registry.snapshot().await.map_err(|e| failed(e.to_string()))?;

        let identity_clock = options.identity_clock.clone().unwrap_or_else(|| clock.clone());
        let tls = load_or_create_tls_identity(&TlsIdentityOptions::new(
            &options.user_data.join(IDENTITY_DIR),
            &options.certificate_hostnames,
            identity_clock.now_ms(),
        ))
        .map_err(failed)?;

        let now_clock = clock.clone();
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || now_clock.now_ms());
        let pairing = Arc::new(PairingService::new(
            &document.instance_id,
            registry.clone(),
            PairingDependencies { now: now.clone(), random: Arc::clone(&options.random) },
            {
                let name = document.display_name.clone();
                aiden_remote_server::devices::pairing_hooks(
                    aiden_remote_server::devices::HostSupport { stream_replay: true, bots: false },
                    Arc::new(move || name.clone()),
                )
            },
        ));

        // Turns over the chat orchestration.
        let effects = Arc::new(aiden_agent_runtime::effects::EffectStore::open(&options.user_data, clock.clone()));
        effects.initialize().map_err(failed)?;
        let providers = ProviderBook::new(stores.clone());
        let workspaces = Arc::new(Workspaces { stores: stores.clone() });
        let folders = Arc::new(Mutex::default());
        let sessions = Arc::new(Sessions::new(options.user_data.clone(), clock.clone(), ids.clone()));
        let book = TurnBook::new(store.clone(), clock.clone(), ids.clone());
        let turns = Arc::new(Turns::new(book.clone(), sessions.clone(), Arc::clone(&folders), workspaces.clone()));
        let limits = Limits::open(&options.user_data, stores.clone(), clock.clone(), ids.clone());
        let runtime = PiRuntime::new(clock.clone(), providers.clone());
        let tools = Arc::new(WorkspaceTools {
            folders: Arc::clone(&folders),
            env: options.child_env.clone(),
            clock: clock.clone(),
        });
        let prompt = Prompt {
            folders: Arc::clone(&folders),
            tools: Arc::clone(&tools),
            workspaces: workspaces.clone(),
            memory: Some(Arc::new(ServerMemoryFacts::new(&options.config_dir, clock.clone()))),
            stable_heads: runtime.stable_heads(),
        };
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(runtime),
            models: Arc::new(providers.clone()),
            tools,
            prompts: Arc::new(prompt),
            approvals: Arc::new(AskPolicy { folders: Arc::clone(&folders) }),
            rules: Some(Arc::new(open_rule_book(options.user_data.clone(), clock.clone(), ids.clone()))),
            limits: Arc::new(limits.clone()),
            usage: None,
            spending: None,
            sessions: sessions.clone(),
            sink: book.clone(),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock.clone(),
            ids: ids.clone(),
        })
        .with_usage_recorder(Arc::new(ServerUsageRecorder {
            usage: limits.usage.clone(),
            providers: providers.clone(),
        }))
        .with_effect_store(effects.clone());
        let commands = service.start();
        turns.attach(service, commands);

        let cancel_turns = turns.clone();
        let approve_turns = turns.clone();
        let streams = StreamService::new(StreamOptions::new(
            now.clone(),
            Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
            Arc::new(move |approval, decision, owner, scope| approve_turns.approve(approval, decision, owner, scope)),
        ))
        .map_err(|e| failed(e.to_string()))?;

        let uuid_ids = ids.clone();
        let chats = Arc::new(
            ChatService::new(ChatServiceDeps {
                store: store.clone(),
                streams: streams.clone(),
                models: Arc::new(Models { providers: providers.clone() }),
                turns: turns.clone() as Arc<dyn TurnRunner>,
                now: now.clone(),
                random: Arc::clone(&options.random),
                uuid: Arc::new(move || uuid_ids.uuid()),
            })
            .map_err(|e| failed(e.to_string()))?,
        );

        let shutdown = CancellationToken::new();
        let display_name = document.display_name.clone();
        let mode = document.connection_mode.as_str().to_owned();
        let router = Arc::new(Router::new(RouterDeps {
            instance_id: document.instance_id.clone(),
            display_name: Arc::new(move || display_name.clone()),
            app_version: options.app_version.clone(),
            platform: Some(if cfg!(target_os = "macos") { "mac" } else { "linux" }.to_owned()),
            host_platform: if cfg!(target_os = "macos") { "darwin" } else { "linux" },
            host_kind: "server",
            connection_mode: Arc::new(move || mode.clone()),
            devices: registry.clone(),
            pairing: Some(pairing.clone()),
            chats: Some(chats.clone()),
            streams: Some(streams.clone()),
            workspaces: Some(workspaces),
            models: Some(Arc::new(Models { providers })),
            usage: Some(Arc::new(limits)),
            now,
            random: Arc::clone(&options.random),
            log: Arc::clone(&options.log),
            sse: options.sse,
            shutdown: shutdown.clone(),
        }));
        let current_tls = Arc::new(Mutex::new(tls.clone()));
        Ok(Self {
            router,
            registry,
            pairing,
            chats,
            turns,
            streams,
            effects,
            tls,
            current_tls,
            options,
            shutdown,
            _lease: lease,
        })
    }

    /// The saved LAN port and whether it is committed.
    pub async fn saved_port(&self) -> Result<(u32, bool), HostOpenError> {
        let document = self.registry.snapshot().await.map_err(|e| failed(e.to_string()))?;
        Ok((document.lan_port, document.lan_port_committed))
    }

    /// Binds and serves. A committed port is used exactly (a phone pinned it, and a legacy odd
    /// or 65535 port stays restart-compatible); otherwise the profile's candidates are tried in
    /// order and the bound one is committed. `port` overrides both; `0` asks the OS (tests) and
    /// commits nothing. While serving, the identity is reloaded every `tls_refresh_interval`
    /// and a renewed leaf is served without a restart.
    pub async fn serve(&self, port: Option<u16>, bind: BindMode) -> Result<RunningServer, HostOpenError> {
        let identity = self.current_identity();
        let tls = TlsConfigCell::new(aiden_remote_tls::server_config(&identity).map_err(failed)?);
        let (saved, committed) = self.saved_port().await?;
        let candidates: Vec<u32> = match port {
            Some(port) => vec![u32::from(port)],
            None if committed => vec![saved],
            None => self.options.port_candidates.clone().unwrap_or_else(|| {
                aiden_remote_host::lan_ports::port_candidates_for_profile(self.options.profile, Some(i64::from(saved)))
            }),
        };
        let mut last_error = None;
        for candidate in candidates {
            let Ok(candidate) = u16::try_from(candidate) else { continue };
            let mut listener_options = ListenerOptions::new(candidate, tls.current());
            listener_options.tls = tls.clone();
            listener_options.bind = bind;
            match aiden_remote_server::server::bind(&listener_options).await {
                Ok(listener) => {
                    let running = aiden_remote_server::server::serve(self.router.clone(), listener, &listener_options)
                        .map_err(failed)?;
                    if candidate != 0
                        && port.is_none()
                        && !committed
                        && let Err(error) = self.registry.commit_lan_port(i64::from(candidate)).await
                    {
                        running.stop(Duration::ZERO).await;
                        return Err(failed(error.to_string()));
                    }
                    self.spawn_tls_refresh(tls);
                    return Ok(running);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(HostOpenError::Failed(match last_error {
            Some(error) => format!("Aiden could not listen on the Remote port: {error}"),
            None => "Aiden could not listen on the Remote port.".to_owned(),
        }))
    }

    /// The identity being served.
    pub fn current_identity(&self) -> TlsIdentity {
        self.current_tls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// TS `refreshTlsIdentity` on an interval: reloads the identity (which reissues a leaf inside
    /// its renewal window, keeping the server key) and swaps a changed one into the listener.
    /// Ends with the host's shutdown, which [`Host::stop`] and [`RunningServer::stop`] cancel.
    fn spawn_tls_refresh(&self, cell: TlsConfigCell) {
        let current = Arc::clone(&self.current_tls);
        let directory = self.options.user_data.join(IDENTITY_DIR);
        let hostnames = self.options.certificate_hostnames.clone();
        let clock = self.options.identity_clock.clone().unwrap_or_else(|| Arc::clone(&self.options.clock));
        let interval = self.options.tls_refresh_interval.max(Duration::from_millis(1));
        let shutdown = self.shutdown.clone();
        let log = Arc::clone(&self.options.log);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = tokio::time::sleep(interval) => {}
                }
                let reloaded =
                    load_or_create_tls_identity(&TlsIdentityOptions::new(&directory, &hostnames, clock.now_ms()));
                let identity = match reloaded {
                    Ok(identity) => identity,
                    Err(_) => {
                        // The served leaf stays; the next tick retries. Paths stay out of logs.
                        log(&tls_refresh_failed());
                        continue;
                    }
                };
                let changed = {
                    let served = current.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    served.certificate_chain != identity.certificate_chain
                };
                if !changed {
                    continue;
                }
                match aiden_remote_tls::server_config(&identity) {
                    Ok(config) => {
                        cell.replace(config);
                        *current.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = identity;
                    }
                    Err(_) => log(&tls_refresh_failed()),
                }
            }
        });
    }

    /// The pairing endpoint for `port`.
    pub fn endpoint(&self, port: u16) -> String {
        format!("https://{}:{port}{}", self.options.endpoint_host, aiden_remote_proto::BASE_PATH)
    }

    /// Opens a pairing window: the QR payload and the manual code.
    pub fn begin_pairing(&self, port: u16) -> Result<(String, String, String), HostOpenError> {
        let endpoint = self.endpoint(port);
        let identity = self.current_identity();
        let pairing = self
            .pairing
            .begin(&endpoint, &identity.server_spki_sha256, PairingTransport::Lan)
            .map_err(|e| failed(e.to_string()))?;
        let payload = qr_payload(&pairing.bootstrap, &identity).map_err(failed)?;
        if let Err(error) = self.pairing.seal_manual_payload(&pairing.session_id, &payload) {
            self.pairing.close(Some(&pairing.session_id));
            return Err(failed(error.to_string()));
        }
        Ok((pairing.session_id, payload, pairing.manual_code))
    }

    /// Revokes `device_id` through the runtime revocation transaction: persists `revokedAt`
    /// first, drains active authorizations, cancels and removes its streams, and denies its
    /// pending approvals.
    pub async fn revoke_device(&self, device_id: &str) -> Result<bool, HostOpenError> {
        struct NoopResource;
        impl aiden_remote_host::revocation::DeviceResource for NoopResource {
            fn revoke_device(&self, _device_id: &str) {}
        }
        let noop = NoopResource;
        let resources = aiden_remote_host::revocation::RevocationResources {
            state: &self.registry,
            streams: Some(&self.streams),
            chats: Some(&noop),
            workspace_owners: &noop,
        };
        aiden_remote_host::revocation::revoke_runtime_device(&resources, device_id)
            .await
            .map_err(|e| failed(e.to_string()))
    }

    /// Stops admitting and drains.
    pub async fn stop(&self, running: RunningServer, drain: Duration) {
        self.shutdown.cancel();
        self.turns.admission().release_all();
        running.stop(drain).await;
    }
}

/// `pairingQrPayload(bootstrap, "lan")`.
pub fn qr_payload(bootstrap: &aiden_json::Value, tls: &TlsIdentity) -> Result<String, String> {
    let body: String = tls.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
    let payload = aiden_json::json!({
        "kind": "aiden-pairing-v1",
        "bootstrap": bootstrap.clone(),
        "trust": {
            "mode": "private-ca",
            "caCertificateDerBase64": base64::engine::general_purpose::STANDARD.encode(der).as_str(),
        },
    });
    let text = aiden_json::to_string(&payload);
    if text.len() > 4_096 {
        return Err("Aiden Remote pairing payload is too large.".to_owned());
    }
    Ok(text)
}
