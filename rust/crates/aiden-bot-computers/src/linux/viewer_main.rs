//! Lends the Computer tab a Bot computer's live screen (`main/services/bot-computers/viewer-main.ts`).
//!
//! Nothing listens until the first grant, which only the person opening a Computer tab asks for.
//! `grant(bot, true)` starts a stopped computer; without `start` one that isn't running is refused.
//! The screen is the one the Bot's `computer` tool uses, so a run has one VNC connection.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use super::device_hub_proxy::{DeviceHubProxy, DeviceHubProxyOptions, start_device_hub_proxy};
use super::host::{BotComputerHostService, BotNameProvider};
use super::sessions::BotComputerSessionsRegistry;
use super::viewer_hub::{
    BOT_COMPUTER_VIEWER_KEY_HEADER, BotComputerViewerHub, BotComputerViewerHubOptions, ViewerControlPort,
    ViewerGrantHost, ViewerScreenProvider, random_viewer_key, start_bot_computer_viewer_hub,
};
use crate::bounded_process::CancelToken;
use crate::host::spawn_detached;
use crate::linux::shared::{BotComputerRunState, BotComputerStatus};
use crate::shared::{BOT_COMPUTER_VIEWER_HOST_ID, BotComputerViewerGrant, DeviceStreamGrant};
use crate::types::{
    BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen, BotComputerStartReason,
};

const DEVICE_STREAM_GRANT_TTL_MS: u64 = 60_000;

fn quitting() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, "Aiden is quitting.")
}

/// What the viewer needs of the host.
#[async_trait::async_trait]
pub trait ViewerHostPort: Send + Sync {
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus>;
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    fn touch(&self, bot_id: &str);
    /// Calls `listener` with the Bot whose computer changed, or `None` for all of them.
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

#[async_trait::async_trait]
impl ViewerHostPort for BotComputerHostService {
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        BotComputerHostService::computer(self, bot_id).await
    }

    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        BotComputerHostService::ensure_running(self, bot_id, reason, cancel).await
    }

    fn touch(&self, bot_id: &str) {
        BotComputerHostService::touch(self, bot_id);
    }

    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(BotComputerHostService::on_change(self, listener))
    }
}

/// What the viewer needs of the sessions.
#[async_trait::async_trait]
pub trait ViewerSessionsPort: Send + Sync {
    async fn running_screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError>;
}

#[async_trait::async_trait]
impl ViewerSessionsPort for BotComputerSessionsRegistry {
    async fn running_screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        BotComputerSessionsRegistry::running_screen(self, bot_id, cancel).await
    }
}

pub struct BotComputerViewerDependencies {
    pub host: Arc<dyn ViewerHostPort>,
    pub sessions: Arc<dyn ViewerSessionsPort>,
    pub control: Arc<dyn ViewerControlPort>,
    pub bot_name: Option<Arc<dyn BotNameProvider>>,
    pub allowed_origins: Vec<String>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

struct StartedViewer {
    hub: Arc<BotComputerViewerHub>,
    proxy: Arc<DeviceHubProxy>,
}

#[derive(Default)]
struct ViewerState {
    closed: bool,
    /// The Bots a grant was lent for, by the VM they had then, first come first.
    vms: HashMap<String, Vec<String>>,
    started: Option<Arc<StartedViewer>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

impl ViewerState {
    fn close_vm(&self, vm_name: &str) {
        if let Some(started) = &self.started {
            started.hub.close_vm(vm_name);
        }
    }

    /// `bot_id` no longer has `vm_name`. Its viewers end with the last Bot that had it.
    fn leave(&mut self, vm_name: &str, bot_id: &str) {
        let Some(bots) = self.vms.get_mut(vm_name) else { return };
        let before = bots.len();
        bots.retain(|shown| shown != bot_id);
        if bots.len() < before && bots.is_empty() {
            self.vms.remove(vm_name);
            self.close_vm(vm_name);
        }
    }

    fn lend(&mut self, vm_name: &str, bot_id: &str) {
        let others: Vec<String> = self.vms.keys().filter(|vm| *vm != vm_name).cloned().collect();
        for other in others {
            self.leave(&other, bot_id);
        }
        let bots = self.vms.entry(vm_name.to_owned()).or_default();
        if !bots.iter().any(|shown| shown == bot_id) {
            bots.push(bot_id.to_owned());
        }
    }
}

pub struct BotComputerViewer {
    deps: BotComputerViewerDependencies,
    inner: Arc<Mutex<ViewerState>>,
    start_lock: tokio::sync::Mutex<()>,
}

/// A computer that stopped, or that the Bot no longer has, ends its viewers; the tab reconnects.
async fn check(host: &Arc<dyn ViewerHostPort>, inner: &Mutex<ViewerState>, vm_name: &str, bot_id: &str) {
    let computer = host.computer(bot_id).await;
    let mut state = inner.lock().unwrap();
    if !state.vms.get(vm_name).is_some_and(|bots| bots.iter().any(|shown| shown == bot_id)) {
        return;
    }
    match computer.filter(|computer| computer.vm_name == vm_name) {
        None => state.leave(vm_name, bot_id),
        Some(computer) if computer.state != BotComputerRunState::Running => state.close_vm(vm_name),
        Some(_) => {}
    }
}

impl BotComputerViewer {
    pub fn new(deps: BotComputerViewerDependencies) -> Self {
        let inner: Arc<Mutex<ViewerState>> = Arc::default();
        let weak = Arc::downgrade(&inner);
        let host = Arc::clone(&deps.host);
        let unsubscribe = deps.host.on_change(Arc::new(move |changed| {
            let Some(inner) = weak.upgrade() else { return };
            let lent: Vec<(String, String)> = {
                let state = inner.lock().unwrap();
                let lent = state.vms.iter().flat_map(|(vm, bots)| bots.iter().map(move |bot| (vm, bot)));
                lent.filter(|(_, bot)| changed.is_none_or(|changed| changed == bot.as_str()))
                    .map(|(vm, bot)| (vm.clone(), bot.clone()))
                    .collect()
            };
            for (vm_name, bot_id) in lent {
                let (host, inner) = (Arc::clone(&host), Arc::clone(&inner));
                // A change can be announced from the UI thread (Take over, Give back).
                spawn_detached(async move { check(&host, &inner, &vm_name, &bot_id).await });
            }
        }));
        inner.lock().unwrap().unsubscribe = Some(unsubscribe);
        Self { deps, inner, start_lock: tokio::sync::Mutex::new(()) }
    }

    async fn possessive(&self, bot_id: &str) -> String {
        let name = match &self.deps.bot_name {
            Some(provider) => provider.bot_name(bot_id).await.ok(),
            None => None,
        };
        let name = name.unwrap_or_else(|| "The Bot".to_owned());
        if name.ends_with('s') { format!("{name}'") } else { format!("{name}'s") }
    }

    async fn ensure_started(&self) -> Result<Arc<StartedViewer>, BotComputerError> {
        let _guard = self.start_lock.lock().await;
        {
            let state = self.inner.lock().unwrap();
            if state.closed {
                return Err(quitting());
            }
            if let Some(started) = &state.started {
                return Ok(Arc::clone(started));
            }
        }
        let failed = |error: String| BotComputerError::new(BotComputerErrorCode::LumeFailed, error);
        let key = random_viewer_key();
        let weak = Arc::downgrade(&self.inner);
        let bots_for_vm = Arc::new(move |vm_name: &str| {
            let Some(inner) = weak.upgrade() else { return Vec::new() };
            let state = inner.lock().unwrap();
            state.vms.get(vm_name).cloned().unwrap_or_default()
        });
        let host = Arc::clone(&self.deps.host);
        let touch = Arc::new(move |bot_id: &str| host.touch(bot_id));
        let sessions = Arc::clone(&self.deps.sessions);
        // Only ever a computer that is already running: this never starts one.
        let screen: ViewerScreenProvider = Arc::new(move |bot_id: String, cancel: CancelToken| {
            let sessions = Arc::clone(&sessions);
            Box::pin(async move {
                let screen = sessions.running_screen(&bot_id, Some(cancel)).await?;
                screen.live_handle().ok_or_else(|| {
                    BotComputerError::new(BotComputerErrorCode::Unsupported, "This computer's screen can't be viewed.")
                })
            })
        });
        let control = Arc::clone(&self.deps.control);
        let hub = start_bot_computer_viewer_hub(BotComputerViewerHubOptions {
            log: self.deps.log.clone(),
            ..BotComputerViewerHubOptions::new(key.clone(), bots_for_vm, screen, control, touch)
        })
        .await
        .map_err(failed)?;
        let hub = Arc::new(hub);
        let origin = hub.origin().to_owned();
        let proxy = start_device_hub_proxy(DeviceHubProxyOptions {
            resolve_hub: Arc::new(move |host_id| (host_id == BOT_COMPUTER_VIEWER_HOST_ID).then(|| origin.clone())),
            allowed_origins: self.deps.allowed_origins.clone(),
            now_ms: None,
            grant_ttl_ms: DEVICE_STREAM_GRANT_TTL_MS,
            hub_headers: BTreeMap::from([(BOT_COMPUTER_VIEWER_KEY_HEADER.to_owned(), key)]),
        })
        .await;
        let proxy = match proxy {
            Ok(proxy) => proxy,
            Err(error) => {
                hub.close().await;
                return Err(failed(error));
            }
        };
        let started = Arc::new(StartedViewer { hub, proxy });
        let closed = {
            let mut state = self.inner.lock().unwrap();
            if !state.closed {
                state.started = Some(Arc::clone(&started));
            }
            state.closed
        };
        if closed {
            started.proxy.close().await;
            started.hub.close().await;
            return Err(quitting());
        }
        Ok(started)
    }

    /// Where the Computer tab connects for this Bot's computer.
    pub async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        if self.inner.lock().unwrap().closed {
            return Err(quitting());
        }
        let Some(computer) = self.deps.host.computer(bot_id).await else {
            let message = format!("{} computer has been removed.", self.possessive(bot_id).await);
            return Err(BotComputerError::new(BotComputerErrorCode::NoComputer, message));
        };
        if start {
            self.deps.host.ensure_running(bot_id, BotComputerStartReason::Viewer, cancel).await?;
        } else if computer.state != BotComputerRunState::Running {
            let message = format!("{} computer isn't running.", self.possessive(bot_id).await);
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, message));
        }
        // The Bot may have moved to another computer while this one started.
        let vm_name = self.deps.host.computer(bot_id).await.map_or(computer.vm_name, |computer| computer.vm_name);
        self.inner.lock().unwrap().lend(&vm_name, bot_id);
        let started = self.ensure_started().await?;
        Ok(BotComputerViewerGrant {
            host_id: BOT_COMPUTER_VIEWER_HOST_ID.to_owned(),
            device_id: vm_name,
            grant: started.proxy.mint_grant(),
        })
    }

    fn started(&self) -> Option<Arc<StartedViewer>> {
        self.inner.lock().unwrap().started.clone()
    }

    pub fn viewers(&self, bot_id: &str) -> usize {
        self.started().map_or(0, |started| started.hub.viewers(bot_id))
    }

    pub fn proxy_origin(&self) -> Option<String> {
        self.started().map(|started| started.proxy.origin().to_owned())
    }

    pub fn mint_proxy_grant(&self) -> Option<DeviceStreamGrant> {
        self.started().map(|started| started.proxy.mint_grant())
    }

    pub fn hub_origin(&self) -> Option<String> {
        self.started().map(|started| started.hub.origin().to_owned())
    }

    pub async fn close(&self) {
        let unsubscribe = {
            let mut state = self.inner.lock().unwrap();
            state.closed = true;
            state.unsubscribe.take()
        };
        if let Some(unsubscribe) = unsubscribe {
            unsubscribe();
        }
        // A start still under way sees `closed` and closes its own hub and proxy.
        let _starting = self.start_lock.lock().await;
        let started = self.inner.lock().unwrap().started.take();
        if let Some(started) = started {
            started.proxy.close().await;
            started.hub.close().await;
        }
    }
}

#[async_trait::async_trait]
impl ViewerGrantHost for BotComputerViewer {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        BotComputerViewer::grant(self, bot_id, start, cancel).await
    }
}
