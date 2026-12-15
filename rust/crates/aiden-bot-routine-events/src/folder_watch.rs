//! File-change triggers (`main/services/bot-routine-events/folder-watch.ts`): one recursive watch per
//! enabled routine, on a folder inside its Bot's home. Changes are coalesced for 30 seconds into one
//! event listing up to 50 paths. The Bot's own `.aiden/` state never triggers it.
//!
//! While the routine's own run is going (several may overlap), changes are held. Once the last run
//! has ended and a short settle has passed, the files that run wrote with its file tools are dropped
//! while they are still exactly the version the Bot wrote. Every other held change goes on as a
//! normal event, so a file the person drops in, edits or deletes mid-run is not lost.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_bots::routine_trigger::{BotRoutineTrigger, matches_trigger_pattern};
use indexmap::{IndexMap, IndexSet};
use tokio::sync::Mutex as AsyncMutex;

use crate::dispatcher::{BotRoutineEvent, EventEmitPort};
use crate::own_writes::BotFileFingerprint;
use crate::runtime_scope::spawn_scoped;
use crate::store::{BOT_ROUTINE_EVENT_COALESCE_MS, BotEventRoutine};
use crate::tasks::{Pending, SetTimer, TimerSlots};
use crate::util::{BoxFuture, compare_js, sha256_hex};

pub const BOT_FOLDER_EVENT_MAX_PATHS: usize = 50;
/// After the last run ends: notices the OS delivers late still count as held.
pub const BOT_FOLDER_OWN_RUN_SETTLE_MS: u64 = 5_000;
/// How long a late notice for a file the Bot wrote is checked against its saved size and time.
const OWN_WRITE_ECHO_MS: i64 = 60_000;
/// Bounded during a storm: the payload shows 50 paths and a count anyway.
const MAX_HELD_PATHS: usize = BOT_FOLDER_EVENT_MAX_PATHS + 1_000;

/// Handle returned by a folder watcher.
pub struct FolderWatchHandle {
    close: Arc<dyn Fn() + Send + Sync>,
}

impl FolderWatchHandle {
    pub fn new(close: impl Fn() + Send + Sync + 'static) -> Self {
        Self { close: Arc::new(close) }
    }
    pub fn close(&self) {
        (self.close)();
    }
}

/// Dependencies for [`create_bot_folder_watches`].
pub struct BotFolderWatchDependencies {
    pub routines: Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<BotEventRoutine>, String>> + Send + Sync>,
    pub home_path: Arc<dyn Fn(String) -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync>,
    pub watch: Arc<
        dyn Fn(
                PathBuf,
                Arc<dyn Fn(Option<String>) + Send + Sync>,
                Arc<dyn Fn() + Send + Sync>,
            ) -> Result<FolderWatchHandle, String>
            + Send
            + Sync,
    >,
    pub dispatcher: Arc<dyn EventEmitPort>,
    pub own_write: Option<Arc<dyn Fn(&BotEventRoutine, &Path, i64) -> Option<BotFileFingerprint> + Send + Sync>>,
    pub stat: Option<Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Option<BotFileFingerprint>> + Send + Sync>>,
    pub refused: Arc<dyn Fn(BotEventRoutine) + Send + Sync>,
    pub accepted: Option<Arc<dyn Fn(BotEventRoutine) + Send + Sync>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub set_timer: SetTimer,
    pub realpath: Option<Arc<dyn Fn(PathBuf) -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync>>,
}

fn sorted_paths(paths: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut paths: Vec<String> = paths.into_iter().collect();
    paths.sort_by(|a, b| compare_js(a, b));
    paths.dedup();
    paths
}

/// `folderEventPayload`: up to 50 sorted paths, then "and N more".
pub fn folder_event_payload(paths: &[String]) -> String {
    let mut lines = sorted_paths(paths.iter().cloned());
    let more = lines.len().saturating_sub(BOT_FOLDER_EVENT_MAX_PATHS);
    lines.truncate(BOT_FOLDER_EVENT_MAX_PATHS);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    lines.join("\n")
}

struct ActiveWatch {
    key: String,
    folder: PathBuf,
    /// Cleared once the watch is closed; a notice still on its way is then ignored.
    live: Arc<AtomicBool>,
    handle: FolderWatchHandle,
}

impl ActiveWatch {
    fn close(&self) {
        self.live.store(false, Ordering::SeqCst);
        self.handle.close();
    }
}

#[derive(Default)]
struct ActiveRun {
    count: usize,
    since: i64,
    held: IndexSet<String>,
    settling: bool,
}

struct Echo {
    fingerprint: BotFileFingerprint,
    until: i64,
}

struct CoalesceWindow {
    paths: IndexSet<String>,
    started_at: i64,
}

/// Every map is keyed by routine id, except `echoes` (`<routine>\0<absolute path>`).
#[derive(Default)]
struct State {
    watches: HashMap<String, ActiveWatch>,
    /// Runs in progress per routine (refcounted), and the changes held meanwhile.
    runs: HashMap<String, ActiveRun>,
    /// Files the Bot wrote, as it left them: a late notice for one is not a new event.
    echoes: HashMap<String, Echo>,
    windows: HashMap<String, CoalesceWindow>,
}

struct FolderWatchesInner {
    deps: BotFolderWatchDependencies,
    /// Never held while a dependency runs.
    state: Mutex<State>,
    coalescing: TimerSlots,
    settling: TimerSlots,
    releasing: Arc<Pending>,
    rearming: AsyncMutex<()>,
    /// Bumped by `dispose`: a rearm still awaiting must not reopen watches.
    generation: AtomicU64,
}

fn trigger_key(trigger: &BotRoutineTrigger) -> String {
    serde_json::to_string(trigger).unwrap_or_default()
}

impl FolderWatchesInner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    async fn realpath(&self, target: PathBuf) -> Option<PathBuf> {
        match &self.deps.realpath {
            Some(realpath) => realpath(target).await.ok(),
            None => tokio::fs::canonicalize(target).await.ok(),
        }
    }

    /// The watched folder, when it exists and resolves inside the Bot's home.
    async fn folder_of(&self, routine: &BotEventRoutine) -> Option<PathBuf> {
        let BotRoutineTrigger::FileChange { folder, .. } = &routine.trigger else { return None };
        let home = (self.deps.home_path)(routine.bot_id.clone()).await.ok()?;
        let home = self.realpath(home).await?;
        let target = self.realpath(home.join(folder.trim_start_matches('/'))).await?;
        let inside = target.strip_prefix(&home).ok()?;
        (!inside.to_string_lossy().starts_with("..")).then_some(target)
    }

    fn flush(&self, routine: &BotEventRoutine) {
        let Some(window) = self.state().windows.remove(&routine.id) else { return };
        let paths = sorted_paths(window.paths);
        if paths.is_empty() {
            return;
        }
        let event_id = sha256_hex(&format!("{}\0{}", window.started_at, paths.join("\0")))[..32].to_owned();
        let event = BotRoutineEvent::simple(event_id, folder_event_payload(&paths));
        let dispatcher = self.deps.dispatcher.clone();
        let (bot_id, id) = (routine.bot_id.clone(), routine.id.clone());
        // The dispatcher reports its own failures.
        spawn_scoped(async move { dispatcher.emit(&bot_id, &id, event).await.ok() });
    }

    fn add(self: &Arc<Self>, routine: &BotEventRoutine, relative: String, epoch: u64) {
        let started_at = (self.deps.now)();
        {
            let mut state = self.state();
            if self.generation() != epoch {
                return;
            }
            if let Some(window) = state.windows.get_mut(&routine.id) {
                if window.paths.len() < MAX_HELD_PATHS {
                    window.paths.insert(relative);
                }
                return;
            }
            let window = CoalesceWindow { paths: IndexSet::from([relative]), started_at };
            state.windows.insert(routine.id.clone(), window);
        }
        let this = self.clone();
        let of = routine.clone();
        self.coalescing.arm(&routine.id, (), |token| {
            let flush = move || {
                if this.coalescing.fire(&of.id, token) {
                    this.flush(&of);
                }
            };
            (self.deps.set_timer)(Box::new(flush), BOT_ROUTINE_EVENT_COALESCE_MS)
        });
    }

    fn noticed(self: &Arc<Self>, routine: &BotEventRoutine, folder: &Path, file: Option<String>, epoch: u64) {
        let Some(file) = file.filter(|file| !file.is_empty()) else { return };
        let relative = file.replace('\\', "/");
        if relative.split('/').any(|part| part == ".aiden") {
            return;
        }
        let BotRoutineTrigger::FileChange { pattern, .. } = &routine.trigger else { return };
        let named = relative.trim_end_matches('/');
        if !matches_trigger_pattern(named.rsplit('/').next().unwrap_or(named), pattern.as_deref()) {
            return;
        }
        let absolute = folder.join(&relative);
        let echo_key = format!("{}\0{}", routine.id, absolute.display());
        let now = (self.deps.now)();
        let echo = {
            let mut state = self.state();
            if let Some(run) = state.runs.get_mut(&routine.id) {
                if run.held.len() < MAX_HELD_PATHS {
                    run.held.insert(relative);
                }
                return;
            }
            match state.echoes.get(&echo_key) {
                Some(echo) if now <= echo.until && self.deps.stat.is_some() => Some(echo.fingerprint),
                _ => {
                    state.echoes.remove(&echo_key);
                    None
                }
            }
        };
        let (Some(left), Some(stat)) = (echo, self.deps.stat.clone()) else {
            return self.add(routine, relative, epoch);
        };
        let this = self.clone();
        let routine = routine.clone();
        let working = self.releasing.start();
        spawn_scoped(async move {
            let _working = working;
            if stat(absolute).await != Some(left) {
                this.state().echoes.remove(&echo_key);
                this.add(&routine, relative, epoch);
            }
        });
    }

    /// The last run ended and the settle passed: drop the Bot's own files that are still the version
    /// it wrote, pass on the rest (a file the person changed or deleted after the Bot wrote it
    /// included).
    async fn release(self: &Arc<Self>, routine: &BotEventRoutine, run: ActiveRun, epoch: u64) {
        let watched = |this: &Self| this.state().watches.get(&routine.id).map(|watch| watch.folder.clone());
        let Some(folder) = watched(self) else { return };
        for relative in run.held {
            let absolute = folder.join(&relative);
            let written = self.deps.own_write.as_ref().and_then(|own| own(routine, &absolute, run.since));
            if let Some(written) = written {
                let current = match &self.deps.stat {
                    Some(stat) => stat(absolute.clone()).await,
                    None => Some(written),
                };
                if current == Some(written) {
                    let echo = Echo { fingerprint: written, until: (self.deps.now)() + OWN_WRITE_ECHO_MS };
                    self.state().echoes.insert(format!("{}\0{}", routine.id, absolute.display()), echo);
                    continue;
                }
            }
            if watched(self).as_ref() != Some(&folder) {
                return;
            }
            self.add(routine, relative, epoch);
        }
    }

    async fn rearm(self: &Arc<Self>, epoch: u64) -> Result<(), String> {
        let wanted: IndexMap<String, BotEventRoutine> = (self.deps.routines)()
            .await?
            .into_iter()
            .filter(|routine| routine.enabled && matches!(routine.trigger, BotRoutineTrigger::FileChange { .. }))
            .map(|routine| (routine.id.clone(), routine))
            .collect();
        let stale: Vec<ActiveWatch> = {
            let mut state = self.state();
            let kept = |id: &str, watch: &ActiveWatch| {
                wanted.get(id).is_some_and(|routine| trigger_key(&routine.trigger) == watch.key)
            };
            let gone: Vec<String> =
                state.watches.iter().filter(|(id, watch)| !kept(id, watch)).map(|(id, _)| id.clone()).collect();
            gone.iter().filter_map(|id| state.watches.remove(id)).collect()
        };
        stale.iter().for_each(ActiveWatch::close);
        for (id, routine) in wanted {
            if self.state().watches.contains_key(&id) {
                continue;
            }
            let folder = self.folder_of(&routine).await;
            if self.generation() != epoch {
                return Ok(());
            }
            let Some(folder) = folder else {
                (self.deps.refused)(routine);
                continue;
            };
            match self.open(&routine, folder, epoch) {
                // Removed between the check and the watch, or out of watch handles: this routine is
                // reported, and the others still get their watches.
                Err(_) => (self.deps.refused)(routine),
                Ok(false) => return Ok(()),
                Ok(true) => {
                    if let Some(accepted) = &self.deps.accepted {
                        accepted(routine);
                    }
                }
            }
        }
        Ok(())
    }

    /// Watches `folder`; false when `dispose` ran meanwhile.
    fn open(self: &Arc<Self>, routine: &BotEventRoutine, folder: PathBuf, epoch: u64) -> Result<bool, String> {
        let live = Arc::new(AtomicBool::new(true));
        let listener = {
            let (this, live) = (self.clone(), live.clone());
            let (routine, folder) = (routine.clone(), folder.clone());
            Arc::new(move |file| {
                if live.load(Ordering::SeqCst) {
                    this.noticed(&routine, &folder, file, epoch);
                }
            })
        };
        // A dead watch leaves the map, so the next rearm makes a fresh one.
        let on_error = {
            let (this, live, id) = (self.clone(), live.clone(), routine.id.clone());
            Arc::new(move || {
                live.store(false, Ordering::SeqCst);
                let dead = {
                    let mut state = this.state();
                    let mine = state.watches.get(&id).is_some_and(|watch| Arc::ptr_eq(&watch.live, &live));
                    if mine { state.watches.remove(&id) } else { None }
                };
                if let Some(dead) = dead {
                    dead.close();
                }
            })
        };
        let handle = (self.deps.watch)(folder.clone(), listener, on_error)?;
        let watch = ActiveWatch { key: trigger_key(&routine.trigger), folder, live: live.clone(), handle };
        let unused = {
            let mut state = self.state();
            if self.generation() == epoch && live.load(Ordering::SeqCst) {
                state.watches.insert(routine.id.clone(), watch)
            } else {
                Some(watch)
            }
        };
        if let Some(unused) = unused {
            unused.close();
        }
        Ok(self.generation() == epoch)
    }
}

/// `BotFolderWatches`.
#[derive(Clone)]
pub struct BotFolderWatches {
    inner: Arc<FolderWatchesInner>,
}

impl BotFolderWatches {
    /// Serialized: overlapping rearms never open two watches for one routine.
    pub async fn rearm(&self) -> Result<(), String> {
        let this = self.inner.clone();
        let epoch = this.generation();
        let rearmed = spawn_scoped(async move {
            let _turn = this.rearming.lock().await;
            this.rearm(epoch).await
        });
        rearmed.await.map_err(|error| error.to_string())?
    }

    /// One of this routine's runs started: hold its folder's changes until the last one ends.
    pub fn run_started(&self, routine: &BotEventRoutine) {
        let since = (self.inner.deps.now)();
        {
            let mut state = self.inner.state();
            let run = state.runs.entry(routine.id.clone()).or_insert(ActiveRun { since, ..ActiveRun::default() });
            run.count += 1;
            run.settling = false;
        }
        self.inner.settling.retain(|id| id != routine.id);
    }

    pub fn run_ended(&self, routine: &BotEventRoutine) {
        {
            let mut state = self.inner.state();
            let Some(run) = state.runs.get_mut(&routine.id) else { return };
            run.count = run.count.saturating_sub(1);
            if run.count > 0 || run.settling {
                return;
            }
            run.settling = true;
        }
        let this = self.inner.clone();
        let routine = routine.clone();
        let id = routine.id.clone();
        self.inner.settling.arm(&id, (), |token| {
            let settled = move || {
                if !this.settling.fire(&routine.id, token) {
                    return;
                }
                let ended = {
                    let mut state = this.state();
                    let over = state.runs.get(&routine.id).is_some_and(|run| run.count == 0);
                    if over { state.runs.remove(&routine.id) } else { None }
                };
                let Some(run) = ended else { return };
                let epoch = this.generation();
                let working = this.releasing.start();
                spawn_scoped(async move {
                    let _working = working;
                    this.release(&routine, run, epoch).await;
                });
            };
            (self.inner.deps.set_timer)(Box::new(settled), BOT_FOLDER_OWN_RUN_SETTLE_MS)
        });
    }

    pub fn dispose(&self) {
        let state = {
            let mut state = self.inner.state();
            self.inner.generation.fetch_add(1, Ordering::SeqCst);
            std::mem::take(&mut *state)
        };
        state.watches.values().for_each(ActiveWatch::close);
        self.inner.coalescing.clear();
        self.inner.settling.clear();
    }

    /// Resolves once a rearm or a release still in progress has finished.
    pub async fn idle(&self) {
        drop(self.inner.rearming.lock().await);
        self.inner.releasing.idle().await;
    }
}

/// `createBotFolderWatches`.
pub fn create_bot_folder_watches(dependencies: BotFolderWatchDependencies) -> BotFolderWatches {
    BotFolderWatches {
        inner: Arc::new(FolderWatchesInner {
            deps: dependencies,
            state: Mutex::default(),
            coalescing: TimerSlots::default(),
            settling: TimerSlots::default(),
            releasing: Arc::default(),
            rearming: AsyncMutex::new(()),
            generation: AtomicU64::new(0),
        }),
    }
}
