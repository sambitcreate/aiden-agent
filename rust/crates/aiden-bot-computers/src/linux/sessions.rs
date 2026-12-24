//! The screens open on Bot computers, each Bot's last pointer, and what each Bot is doing
//! (`main/services/bot-computers/sessions.ts`).

use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::shared::{BotComputerPointer, BotComputerRunState, BotComputerStatus};
use crate::types::{
    BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen, BotComputerStartReason,
};

type ActivityListener = Arc<dyn Fn(&str) + Send + Sync>;

struct ActivityInner {
    map: HashMap<String, String>,
    listeners: Vec<(u64, ActivityListener)>,
    next_id: u64,
}

/// Activity tracker ("Ada is using Safari") (`createBotComputerActivity`).
#[derive(Clone, Default)]
pub struct BotComputerActivity {
    inner: Arc<Mutex<ActivityInner>>,
}

impl Default for ActivityInner {
    fn default() -> Self {
        Self { map: HashMap::new(), listeners: Vec::new(), next_id: 1 }
    }
}

impl BotComputerActivity {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, bot_id: &str) -> Option<String> {
        self.inner.lock().unwrap().map.get(bot_id).cloned()
    }

    pub fn set(&self, bot_id: &str, text: Option<&str>) {
        let next: String = text.map(|t| t.trim().chars().take(200).collect()).unwrap_or_default();
        let listeners = {
            let mut inner = self.inner.lock().unwrap();
            let prev = inner.map.get(bot_id).cloned().unwrap_or_default();
            if next.is_empty() {
                inner.map.remove(bot_id);
            } else {
                inner.map.insert(bot_id.to_owned(), next.clone());
            }
            if prev == next {
                return;
            }
            inner.listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect::<Vec<_>>()
        };
        for cb in listeners {
            cb(bot_id);
        }
    }

    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> impl FnOnce() + Send + 'static {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id;
            inner.next_id += 1;
            inner.listeners.push((id, Arc::new(listener)));
            id
        };
        let inner = Arc::clone(&self.inner);
        move || {
            inner.lock().unwrap().listeners.retain(|(lid, _)| *lid != id);
        }
    }
}

type HostChangeListener = Arc<dyn Fn(Option<&str>) + Send + Sync>;
type BotNameLookup = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Host subset needed by [`BotComputerSessionsRegistry`].
#[async_trait]
pub trait SessionsHostPort: Send + Sync {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection>;
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus>;
    fn on_change(&self, listener: HostChangeListener);
}

/// Screen factory installed by the viewer (`BotComputerScreenFactory`).
#[async_trait]
pub trait BotComputerScreenFactory: Send + Sync {
    async fn open(
        &self,
        connection: &BotComputerConnection,
        cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError>;
}

struct SharedOpen {
    key: String,
    cancel: CancelToken,
    waiters: Mutex<Option<usize>>, // None = infinite (caller without cancel token)
    abandoned: std::sync::atomic::AtomicBool,
    settled: std::sync::atomic::AtomicBool,
    result: tokio::sync::watch::Receiver<Option<Result<Arc<dyn BotComputerScreen>, BotComputerError>>>,
}

fn connection_key(c: &BotComputerConnection) -> String {
    format!("{}\0{}\0{}", c.vm_name, c.vnc.port, c.vnc.password)
}

fn screen_open_cancelled() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, "Opening the computer's screen was cancelled.")
}

/// Screens, pointers and activity (`createBotComputerSessions`). Bots on one computer share its
/// screen, so screens are kept per VM; pointers and activity belong to the Bot.
#[derive(Clone)]
pub struct BotComputerSessionsRegistry {
    host: Arc<dyn SessionsHostPort>,
    pub control: BotComputerControlRegistry,
    pub activity: BotComputerActivity,
    bot_name: Option<BotNameLookup>,
    factory: Arc<Mutex<Option<Arc<dyn BotComputerScreenFactory>>>>,
    /// By VM name.
    screens: Arc<Mutex<HashMap<String, Arc<SharedOpen>>>>,
    /// The VM each Bot last opened a screen on.
    opened_on: Arc<Mutex<HashMap<String, String>>>,
    pointers: Arc<Mutex<HashMap<String, BotComputerPointer>>>,
}

impl BotComputerSessionsRegistry {
    pub fn new(
        host: Arc<dyn SessionsHostPort>,
        control: BotComputerControlRegistry,
        activity: Option<BotComputerActivity>,
        bot_name: Option<BotNameLookup>,
    ) -> Self {
        let reg = Self {
            host: Arc::clone(&host),
            control,
            activity: activity.unwrap_or_default(),
            bot_name,
            factory: Arc::new(Mutex::new(None)),
            screens: Arc::new(Mutex::new(HashMap::new())),
            opened_on: Arc::new(Mutex::new(HashMap::new())),
            pointers: Arc::new(Mutex::new(HashMap::new())),
        };
        let listening = reg.clone();
        host.on_change(Arc::new(move |bot_id| {
            let reg = listening.clone();
            let bot_id = bot_id.map(str::to_owned);
            crate::host::spawn_detached(async move { reg.host_changed(bot_id).await });
        }));
        reg
    }

    pub fn set_screen_factory(&self, factory: Arc<dyn BotComputerScreenFactory>) {
        *self.factory.lock().unwrap() = Some(factory);
        let ids: Vec<String> = self.screens.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.drop_screen(&id);
        }
    }

    /// Closes the screen of a computer no Bot is running on any more, and forgets the pointers of
    /// Bots whose own computer stopped.
    async fn host_changed(&self, bot_id: Option<String>) {
        let vm_names: Vec<String> = match &bot_id {
            Some(bot_id) => self.opened_on.lock().unwrap().get(bot_id).cloned().into_iter().collect(),
            None => self.screens.lock().unwrap().keys().cloned().collect(),
        };
        // Bots with a pointer but no screen of their own: input can arrive before one opens.
        let alone: Vec<String> = {
            let opened_on = self.opened_on.lock().unwrap();
            let pointers = self.pointers.lock().unwrap();
            pointers
                .keys()
                .filter(|id| !opened_on.contains_key(*id) && bot_id.as_ref().is_none_or(|bot_id| bot_id == *id))
                .cloned()
                .collect()
        };
        for id in alone {
            self.running_on(&id).await;
        }
        for vm_name in vm_names {
            let bots: Vec<String> = {
                let opened_on = self.opened_on.lock().unwrap();
                opened_on.iter().filter(|(_, vm)| **vm == vm_name).map(|(id, _)| id.clone()).collect()
            };
            let mut in_use = false;
            for id in bots {
                in_use |= self.running_on(&id).await.as_deref() == Some(&vm_name);
            }
            if !in_use {
                self.drop_screen(&vm_name);
            }
        }
    }

    /// The VM this Bot's computer runs in now. One that isn't running loses its pointer.
    async fn running_on(&self, bot_id: &str) -> Option<String> {
        let computer = self.host.computer(bot_id).await.filter(|c| c.state == BotComputerRunState::Running);
        if computer.is_none() {
            self.pointers.lock().unwrap().remove(bot_id);
        }
        computer.map(|computer| computer.vm_name)
    }

    fn drop_screen(&self, vm_name: &str) {
        let removed = self.screens.lock().unwrap().remove(vm_name);
        if let Some(entry) = removed {
            let mut rx = entry.result.clone();
            crate::host::spawn_detached(async move {
                loop {
                    let screen = rx.borrow().as_ref().and_then(|r| r.as_ref().ok().cloned());
                    if let Some(screen) = screen {
                        let _ = screen.close().await;
                        break;
                    }
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            });
        }
    }

    fn require_factory(&self, bot_id: &str) -> Result<Arc<dyn BotComputerScreenFactory>, BotComputerError> {
        if let Some(f) = self.factory.lock().unwrap().clone() {
            return Ok(f);
        }
        let name = self.bot_name.as_ref().map_or_else(|| "The Bot".to_owned(), |f| f(bot_id));
        Err(BotComputerError::new(
            BotComputerErrorCode::Unsupported,
            format!("{name}'s computer screen isn't available in this build."),
        ))
    }

    async fn open_for(
        &self,
        factory: Arc<dyn BotComputerScreenFactory>,
        bot_id: &str,
        connection: BotComputerConnection,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let vm_name = connection.vm_name.clone();
        self.opened_on.lock().unwrap().insert(bot_id.to_owned(), vm_name.clone());
        let key = connection_key(&connection);
        let entry = {
            let existing = self.screens.lock().unwrap().get(&vm_name).cloned();
            if let Some(cached) = existing
                && cached.key == key
            {
                cached
            } else {
                self.drop_screen(&vm_name);
                if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                    return Err(screen_open_cancelled());
                }
                let open_cancel = CancelToken::new();
                let (tx, rx) = tokio::sync::watch::channel(None);
                let shared = Arc::new(SharedOpen {
                    key,
                    cancel: open_cancel.clone(),
                    waiters: Mutex::new(Some(0)),
                    abandoned: std::sync::atomic::AtomicBool::new(false),
                    settled: std::sync::atomic::AtomicBool::new(false),
                    result: rx,
                });
                self.screens.lock().unwrap().insert(vm_name.clone(), Arc::clone(&shared));
                let screens_map = Arc::clone(&self.screens);
                let opened_vm = vm_name.clone();
                let shared_bg = Arc::clone(&shared);
                tokio::spawn(async move {
                    let res = factory.open(&connection, open_cancel).await;
                    shared_bg.settled.store(true, std::sync::atomic::Ordering::SeqCst);
                    match &res {
                        Ok(screen) => {
                            if shared_bg.abandoned.load(std::sync::atomic::Ordering::SeqCst) {
                                let _ = screen.close().await;
                            }
                        }
                        Err(_) => {
                            let mut map = screens_map.lock().unwrap();
                            if map.get(&opened_vm).is_some_and(|e| Arc::ptr_eq(e, &shared_bg)) {
                                map.remove(&opened_vm);
                            }
                        }
                    }
                    let _ = tx.send(Some(res));
                });
                shared
            }
        };

        if let Some(res) = entry.result.borrow().as_ref() {
            return res.clone();
        }
        if cancel.is_none() {
            *entry.waiters.lock().unwrap() = None;
        } else {
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return Err(screen_open_cancelled());
            }
            let mut w = entry.waiters.lock().unwrap();
            if let Some(count) = w.as_mut() {
                *count += 1;
            }
        }

        let mut rx = entry.result.clone();
        let wait_fut = async {
            loop {
                if let Some(res) = rx.borrow().as_ref() {
                    return res.clone();
                }
                if rx.changed().await.is_err() {
                    return Err(screen_open_cancelled());
                }
            }
        };
        let cancel_fut = async {
            match &cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            res = wait_fut => res,
            () = cancel_fut => {
                let mut w = entry.waiters.lock().unwrap();
                if let Some(count) = w.as_mut() {
                    *count = count.saturating_sub(1);
                    if !entry.settled.load(std::sync::atomic::Ordering::SeqCst) && *count == 0 {
                        entry.abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
                        entry.cancel.cancel();
                        let mut map = self.screens.lock().unwrap();
                        if map.get(&vm_name).is_some_and(|e| Arc::ptr_eq(e, &entry)) {
                            map.remove(&vm_name);
                        }
                    }
                }
                Err(screen_open_cancelled())
            }
        }
    }

    pub async fn screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
        reason: BotComputerStartReason,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let factory = self.require_factory(bot_id)?;
        let conn = self.host.ensure_running(bot_id, reason, cancel.clone()).await?;
        self.open_for(factory, bot_id, conn, cancel).await
    }

    pub async fn running_screen(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let factory = self.require_factory(bot_id)?;
        let conn = self
            .host
            .running_connection(bot_id)
            .ok_or_else(|| BotComputerError::new(BotComputerErrorCode::Cancelled, "The computer isn't running."))?;
        self.open_for(factory, bot_id, conn, cancel).await
    }

    pub fn record_pointer(&self, bot_id: &str, pointer: BotComputerPointer) {
        if pointer.x.is_finite()
            && pointer.y.is_finite()
            && pointer.width.is_finite()
            && pointer.height.is_finite()
            && pointer.width > 0.0
            && pointer.height > 0.0
        {
            self.pointers.lock().unwrap().insert(bot_id.to_owned(), pointer);
        }
    }

    pub fn last_pointer(&self, bot_id: &str) -> Option<BotComputerPointer> {
        self.pointers.lock().unwrap().get(bot_id).copied()
    }

    pub fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.activity.set(bot_id, text);
    }
}

#[async_trait]
impl SessionsHostPort for crate::host::BotComputerHostService {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        crate::host::BotComputerHostService::ensure_running(self, bot_id, reason, cancel).await
    }

    fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection> {
        crate::host::BotComputerHostService::running_connection(self, bot_id)
    }

    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        crate::host::BotComputerHostService::computer(self, bot_id).await
    }

    fn on_change(&self, listener: HostChangeListener) {
        let _ = crate::host::BotComputerHostService::on_change(self, listener);
    }
}
