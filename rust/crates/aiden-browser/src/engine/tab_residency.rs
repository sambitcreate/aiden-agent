//! The browser service's side of [`crate::residency`]: gathering what goes on in each tab, taking
//! the steps the state machine proposes, and opening a hibernated tab's page again when it is next
//! wanted.
//!
//! The host calls [`BrowserService::sweep_tabs`] as it polls. The sweep never waits for the engine:
//! the steps that do ([`TabStep`]) are handed back for [`BrowserService::take_tab_step`] on another
//! thread. A command that needs the page calls [`BrowserService::wake_tab`] first.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{BrowserEngine, BrowserEngineError, BrowserService, EnginePageInfo, SidecarBrowserEngine, UserAction};
use crate::residency::{
    HIBERNATE_AFTER, HIBERNATE_AFTER_LOW_MEMORY, PageRoom, ResidencyBlocker, ResidencyStep, TabResidency, crowded_out,
    is_sign_in_url,
};
use crate::scheduling::lock;
use crate::types::{BrowserAppearance, BrowserProfileKind, BrowserTab, BrowserViewport, BrowserViewportMode};

/// How often a sweep looks at the tabs. The first step is a minute away.
const SWEEP_EVERY: Duration = Duration::from_secs(1);
/// How long it counts what the computer said about its memory.
const MEMORY_KNOWN_FOR: Duration = Duration::from_secs(60);

/// A step for [`BrowserService::take_tab_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabStep {
    /// The tab.
    pub tab_id: String,
    /// What to do to its page.
    pub step: ResidencyStep,
}

/// What one sweep decided.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabSweep {
    /// Steps that wait for the engine.
    pub steps: Vec<TabStep>,
    /// Tabs whose last painted frame the engine just forgot: the host drops its copy too.
    pub dropped_frames: Vec<String>,
    /// [`BrowserService::check_memory`] is due, on another thread.
    pub check_memory: bool,
    /// Look again no later than this, even if nothing else happens.
    pub next: Option<Duration>,
}

#[derive(Default)]
struct Entry {
    state: TabResidency,
    /// A step is with the engine.
    in_flight: bool,
    /// What kept the tab from its last refused step.
    blockers: Vec<ResidencyBlocker>,
    /// The person stopped the load before there was a page to stop.
    stopped: bool,
    /// Held while the page is being closed or opened.
    gate: Arc<Mutex<()>>,
}

struct Popup {
    opener: String,
    /// It showed a sign-in page: its opener waits for the outcome.
    signs_in: bool,
}

/// Whether this computer is short of memory; [`aiden_core::host_memory::host_memory_is_low`] but in
/// tests.
type MemoryProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// What the computer last said about its memory.
#[derive(Default)]
struct Memory {
    /// Whether it was low, and when it said so.
    said: Option<(Duration, bool)>,
    /// Another thread asks it.
    asking: bool,
}

impl Memory {
    fn known(&self, now: Duration) -> Option<bool> {
        self.said.filter(|(at, _)| now.saturating_sub(*at) < MEMORY_KNOWN_FOR).map(|(_, low)| low)
    }
}

/// Every tab's residency.
pub(super) struct TabResidencies {
    clock: Mutex<Arc<dyn aiden_core::Clock>>,
    swept: Mutex<Option<Duration>>,
    memory: Mutex<Memory>,
    memory_probe: Mutex<MemoryProbe>,
    tabs: Mutex<HashMap<String, Entry>>,
    /// Popups still open, by tab.
    popups: Mutex<HashMap<String, Popup>>,
    /// The size of each tab's slot, for the page that replaces a closed one.
    slots: Mutex<HashMap<String, (f32, f32, f32)>>,
    /// The engine process each page opened in ([`BrowserEngine::process_generation`]).
    engines: Mutex<HashMap<String, u64>>,
}

impl Default for TabResidencies {
    fn default() -> Self {
        Self {
            clock: Mutex::new(Arc::new(aiden_core::SystemClock::new())),
            swept: Mutex::default(),
            memory: Mutex::default(),
            memory_probe: Mutex::new(Arc::new(aiden_core::host_memory::host_memory_is_low)),
            tabs: Mutex::default(),
            popups: Mutex::default(),
            slots: Mutex::default(),
            engines: Mutex::default(),
        }
    }
}

impl TabResidencies {
    fn now(&self) -> Duration {
        let clock = Arc::clone(&lock(&self.clock));
        clock.monotonic()
    }

    fn state(&self, tab_id: &str) -> TabResidency {
        lock(&self.tabs).get(tab_id).map(|entry| entry.state).unwrap_or_default()
    }

    /// Whether `tab_id` has no page: what the engine still says about it is about the closed one.
    pub(super) fn is_hibernated(&self, tab_id: &str) -> bool {
        self.state(tab_id).is_hibernated()
    }

    /// `tab_id` has no page, and another thread is about to open it.
    pub(super) fn opening(&self, tab_id: &str) {
        let mut tabs = lock(&self.tabs);
        let entry = tabs.entry(tab_id.to_owned()).or_default();
        entry.state = TabResidency::Hibernated { failed: false };
        entry.in_flight = true;
        entry.stopped = false;
    }

    /// Whether `tab_id` gets its page right now.
    pub(super) fn is_opening(&self, tab_id: &str) -> bool {
        lock(&self.tabs).get(tab_id).is_some_and(|entry| entry.in_flight && entry.state.is_hibernated())
    }

    /// Stop `tab_id` once it has its page. False when it is not about to get one.
    pub(super) fn stop_opening(&self, tab_id: &str) -> bool {
        let mut tabs = lock(&self.tabs);
        let Some(entry) = tabs.get_mut(tab_id).filter(|e| e.in_flight && e.state.is_hibernated()) else { return false };
        entry.stopped = true;
        true
    }

    /// `tab_id` opened from `opener` as a popup at `url`.
    pub(super) fn popup_opened(&self, tab_id: &str, opener: &str, url: &str) {
        let popup = Popup { opener: opener.to_owned(), signs_in: is_sign_in_url(url) };
        lock(&self.popups).insert(tab_id.to_owned(), popup);
    }

    /// The tab closed.
    pub(super) fn forget(&self, tab_id: &str) {
        lock(&self.tabs).remove(tab_id);
        lock(&self.slots).remove(tab_id);
        lock(&self.engines).remove(tab_id);
        lock(&self.popups).remove(tab_id);
    }

    fn in_sign_in(&self, tab: &BrowserTab) -> bool {
        let here = is_sign_in_url(&tab.url);
        let mut popups = lock(&self.popups);
        if let Some(popup) = popups.get_mut(&tab.id) {
            popup.signs_in |= here;
        }
        here || popups.iter().any(|(id, popup)| popup.signs_in && (*id == tab.id || popup.opener == tab.id))
    }
}

/// What a tab's page takes from the tab when it opens.
#[derive(Debug, PartialEq)]
struct PageLook {
    slot: Option<(f32, f32, f32)>,
    viewport: BrowserViewport,
    zoom: f64,
    appearance: BrowserAppearance,
    muted: bool,
    visible: bool,
}

/// One tab as a sweep sees it.
struct Facts {
    awake: bool,
    blockers: Vec<ResidencyBlocker>,
}

impl BrowserService {
    /// The clock tab residency reads; tests drive a fake one.
    pub fn set_residency_clock(&self, clock: Arc<dyn aiden_core::Clock>) {
        *lock(&self.residency.clock) = clock;
    }

    /// What says whether this computer is short of memory; tests give their own.
    pub fn set_memory_probe(&self, probe: impl Fn() -> bool + Send + Sync + 'static) {
        *lock(&self.residency.memory_probe) = Arc::new(probe);
    }

    /// Ask this computer whether it is short of memory, for the next sweep. Waits for the answer.
    pub fn check_memory(&self) {
        let probe = Arc::clone(&lock(&self.residency.memory_probe));
        let low = probe();
        *lock(&self.residency.memory) = Memory { said: Some((self.residency.now(), low)), asking: false };
    }

    /// Where `tab_id` is between shown and hibernated.
    pub fn tab_residency(&self, tab_id: &str) -> TabResidency {
        self.residency.state(tab_id)
    }

    /// Whether `tab_id` gets its page right now: it is loading, and there is nothing to draw yet.
    pub fn tab_opening(&self, tab_id: &str) -> bool {
        self.residency.is_opening(tab_id)
    }

    /// What the engine or the tab's own state gave for its last refused step.
    pub fn tab_residency_blockers(&self, tab_id: &str) -> Vec<ResidencyBlocker> {
        lock(&self.residency.tabs).get(tab_id).map(|entry| entry.blockers.clone()).unwrap_or_default()
    }

    fn facts(&self, workspace_id: &str, tab: &BrowserTab) -> Facts {
        use ResidencyBlocker as B;
        let bot = crate::bot_workspaces::bot_id_for_browser_workspace(workspace_id).is_some();
        let guards_credentials =
            lock(&self.bot_tabs).get(&tab.id).is_some_and(|b| b.hold_id.is_some() || b.held_fields_observation_lost);
        let checks = [
            (B::Loading, tab.loading || lock(&self.load_waiters).contains_key(&tab.id)),
            (B::Loading, lock(&self.preview_navigations).contains_key(&tab.id)),
            (B::Audio, tab.audible),
            (B::SignIn, self.residency.in_sign_in(tab)),
            (B::PopupWindow, self.has_popup_window(&tab.id)),
            (B::PageTool, tab.grabbing == Some(true)),
            (B::CredentialHold, tab.held_for_person.is_some() || guards_credentials),
            (B::Recording, tab.recording || lock(&self.recording_leases).contains_key(&tab.id)),
            (B::AgentWork, tab.agent_controlling),
            (B::Crashed, tab.crashed || self.crash_recovery.scheduled(&tab.id)),
            (B::Private, tab.profile_id == "incognito"),
            (B::BotTab, bot),
            (B::NoAddress, tab.url.is_empty() || tab.url == "about:blank"),
            (B::LocalPreview, self.files.get().is_some_and(|files| files.is_preview_url(&tab.url))),
        ];
        Facts {
            awake: tab.visible == Some(true)
                || tab.floating
                || tab.picture_in_picture == Some(true)
                || !self.background_throttling(&tab.id),
            blockers: checks.into_iter().filter_map(|(blocker, holds)| holds.then_some(blocker)).collect(),
        }
    }

    /// Every tab with its workspace.
    fn all_tabs(&self) -> Vec<(String, BrowserTab)> {
        let guard = lock(&self.inner);
        guard
            .workspaces
            .iter()
            .flat_map(|(ws, workspace)| {
                workspace.tabs.iter().map(|tab| {
                    let mut tab = tab.clone();
                    let private = |p: &crate::types::BrowserProfile| p.kind == BrowserProfileKind::Incognito;
                    if guard.profiles.iter().any(|p| p.id == tab.profile_id && private(p)) {
                        tab.profile_id = "incognito".to_owned();
                    }
                    (ws.clone(), tab)
                })
            })
            .collect()
    }

    pub(super) fn find_tab(&self, tab_id: &str) -> Option<(String, BrowserTab)> {
        self.all_tabs().into_iter().find(|(_, tab)| tab.id == tab_id)
    }

    /// Look at every tab: hidden ones move toward hibernation, one that is shown again comes back.
    /// `held` names tabs the host itself is working on (Element Grab, an open annotation). Never
    /// starts the engine and never waits for it.
    pub fn sweep_tabs(&self, held: &[(String, ResidencyBlocker)]) -> TabSweep {
        let now = self.residency.now();
        let shown_without_page = |(_, tab): &(String, BrowserTab)| {
            tab.visible == Some(true) && self.residency.state(&tab.id) == TabResidency::Hibernated { failed: false }
        };
        let tabs = self.all_tabs();
        {
            let mut swept = lock(&self.residency.swept);
            if swept.is_some_and(|at| now.saturating_sub(at) < SWEEP_EVERY) && !tabs.iter().any(shown_without_page) {
                return TabSweep { next: (!tabs.is_empty()).then_some(SWEEP_EVERY), ..TabSweep::default() };
            }
            *swept = Some(now);
        }
        // A sweep that ran beside a close may have entered the closed tab again.
        lock(&self.residency.tabs).retain(|id, _| tabs.iter().any(|(_, tab)| tab.id == *id));
        let engine = self.engine();
        let running = engine.is_running();
        let mut sweep = TabSweep::default();
        let looks: Vec<(String, BrowserTab, Facts)> = tabs
            .into_iter()
            .map(|(workspace_id, tab)| {
                let mut facts = self.facts(&workspace_id, &tab);
                facts.blockers.extend(held.iter().filter(|(id, _)| *id == tab.id).map(|(_, blocker)| *blocker));
                (workspace_id, tab, facts)
            })
            .collect();
        // The tabs that could lose their page, and since when. One the engine kept is not counted.
        let idle: Vec<(String, Duration)> = {
            let entries = lock(&self.residency.tabs);
            let since = |tab_id: &str| {
                let Some(entry) = entries.get(tab_id) else { return Some(now) };
                entry.state.idle_since(now).filter(|_| entry.blockers.is_empty())
            };
            let could_go = looks.iter().filter(|(_, _, facts)| running && !facts.awake && facts.blockers.is_empty());
            could_go.filter_map(|(_, tab, _)| Some((tab.id.clone(), since(&tab.id)?))).collect()
        };
        // Whether memory is low matters only to a tab between the two limits.
        let mut memory_matters_in = idle
            .iter()
            .map(|(_, since)| now.saturating_sub(*since))
            .filter(|idle_for| *idle_for < HIBERNATE_AFTER)
            .map(|idle_for| HIBERNATE_AFTER_LOW_MEMORY.saturating_sub(idle_for))
            .min();
        let low_memory = {
            let mut memory = lock(&self.residency.memory);
            let known = memory.known(now);
            if memory_matters_in == Some(Duration::ZERO) {
                memory_matters_in = Some(if known.is_some() { MEMORY_KNOWN_FOR } else { SWEEP_EVERY });
                sweep.check_memory = known.is_none() && !std::mem::replace(&mut memory.asking, known.is_none());
            }
            known == Some(true)
        };
        sweep.next = memory_matters_in.map(|wait| wait.max(SWEEP_EVERY));
        let crowded = crowded_out(idle);
        for (workspace_id, tab, facts) in looks {
            let room = if crowded.contains(&tab.id) {
                PageRoom::Crowded
            } else if low_memory {
                PageRoom::LowMemory
            } else {
                PageRoom::Enough
            };
            let step = {
                let mut entries = lock(&self.residency.tabs);
                let entry = entries.entry(tab.id.clone()).or_default();
                if entry.in_flight || !(running || entry.state.is_hibernated()) {
                    continue;
                }
                let step = entry.state.step(now, facts.awake, &facts.blockers, room);
                entry.in_flight =
                    matches!(step, Some(ResidencyStep::Freeze | ResidencyStep::Hibernate | ResidencyStep::Wake));
                let next = entry.state.next_step_in(now, room).map(|wait| wait.max(SWEEP_EVERY));
                sweep.next = [sweep.next, next].into_iter().flatten().min();
                step
            };
            match step {
                None => {}
                Some(step @ (ResidencyStep::DropSnapshot | ResidencyStep::Thaw)) => {
                    // Neither has a reply: a stopped engine has nothing left to do it to.
                    drop(engine.tab_step(&tab.id, step));
                    if step == ResidencyStep::DropSnapshot {
                        sweep.dropped_frames.push(tab.id);
                    }
                }
                Some(step) => {
                    if step == ResidencyStep::Wake {
                        self.show_loading(&workspace_id, &tab.id);
                    }
                    sweep.steps.push(TabStep { tab_id: tab.id, step });
                }
            }
        }
        sweep
    }

    pub(super) fn show_loading(&self, workspace_id: &str, tab_id: &str) {
        self.change_tab(workspace_id, tab_id, |tab| {
            tab.loading = true;
            tab.error = None;
        });
    }

    pub(super) fn change_tab(&self, workspace_id: &str, tab_id: &str, change: impl FnOnce(&mut BrowserTab)) {
        self.with_tab_state(workspace_id, tab_id, change);
        if let Some(workspace) = lock(&self.inner).workspaces.get_mut(workspace_id) {
            workspace.revision += 1;
        }
        self.state_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Carry out a step [`Self::sweep_tabs`] proposed. Waits for the engine. Returns whether the
    /// tab moved: it stays when it is wanted again, busy, or the engine sees a reason to keep it.
    pub fn take_tab_step(&self, step: &TabStep) -> bool {
        let gate = lock(&self.residency.tabs).get(&step.tab_id).map(|entry| Arc::clone(&entry.gate));
        let Some(gate) = gate else { return false };
        let _held = lock(&gate);
        if step.step == ResidencyStep::Wake {
            // A command may have opened it while this step waited.
            return !self.residency.is_hibernated(&step.tab_id) || self.open_hibernated(&step.tab_id, false).is_ok();
        }
        if let Some(entry) = lock(&self.residency.tabs).get_mut(&step.tab_id)
            && entry.state == TabResidency::Active
        {
            // A command used the page while this step waited.
            entry.in_flight = false;
            return false;
        }
        let closing = step.step == ResidencyStep::Hibernate;
        let Some((workspace_id, tab)) = self.find_tab(&step.tab_id) else { return false };
        let facts = self.facts(&workspace_id, &tab);
        let stopped = |blockers: &[ResidencyBlocker]| blockers.iter().any(|b| closing || b.stops_freezing());
        let blockers = if facts.awake {
            vec![ResidencyBlocker::Visible]
        } else if stopped(&facts.blockers) {
            facts.blockers
        } else {
            match self.engine().tab_step(&step.tab_id, step.step) {
                Ok(reasons) => reasons.iter().map(|reason| ResidencyBlocker::from_engine(reason)).collect(),
                Err(_) => vec![ResidencyBlocker::Unknown],
            }
        };
        let done = blockers.is_empty();
        let now = self.residency.now();
        if let Some(entry) = lock(&self.residency.tabs).get_mut(&step.tab_id) {
            entry.in_flight = false;
            if done {
                entry.state.done(step.step);
            } else {
                entry.state.refused(step.step, now);
            }
            entry.blockers = blockers;
        }
        if done && closing {
            self.page_closed(&workspace_id, &step.tab_id);
        }
        done
    }

    /// The tab's page is gone; the tab is not.
    fn page_closed(&self, workspace_id: &str, tab_id: &str) {
        self.crash_recovery.forget(tab_id);
        self.navigation.forget(tab_id);
        if let Some(workspace) = lock(&self.inner).workspaces.get_mut(workspace_id) {
            workspace.applied_page_seq.remove(tab_id);
            // The next page counts its navigations from one: fold the old counts in, so an approval
            // given for this page never matches the next one.
            let revision = workspace.document_revisions.entry(tab_id.to_owned()).or_default();
            revision.local_started += revision.engine_started + 1;
            revision.engine_started = 0;
            revision.engine_committed = 0;
        }
        self.change_tab(workspace_id, tab_id, |tab| {
            tab.can_go_back = false;
            tab.can_go_forward = false;
        });
    }

    /// Make sure `tab_id` has a running page before a command reaches into it, and start its idle
    /// time over. With `wait` a page that has to be opened again has loaded when this returns.
    /// Waits for the engine only when the tab was hibernated.
    pub fn wake_tab(&self, tab_id: &str, wait: bool) -> Result<(), BrowserEngineError> {
        let gate = {
            let mut entries = lock(&self.residency.tabs);
            let Some(entry) = entries.get_mut(tab_id) else { return Ok(()) };
            if !entry.in_flight && !entry.state.is_hibernated() {
                // The engine thaws a frozen page itself when the command arrives.
                entry.state = TabResidency::Active;
                return Ok(());
            }
            Arc::clone(&entry.gate)
        };
        let _held = lock(&gate);
        if self.residency.is_hibernated(tab_id) {
            return self.open_hibernated(tab_id, wait);
        }
        if let Some(entry) = lock(&self.residency.tabs).get_mut(tab_id) {
            entry.state = TabResidency::Active;
        }
        Ok(())
    }

    /// `tab_id` has its page in the engine that runs now.
    pub(super) fn page_opened(&self, tab_id: &str) {
        lock(&self.residency.engines).insert(tab_id.to_owned(), self.engine().process_generation());
    }

    /// A page whose engine process ended is gone, though its tab did not hear of it: from here on
    /// the tab is one without a page, so the next command opens its address again.
    pub(super) fn give_up_lost_page(&self, tab_id: &str) {
        let engine = self.engine();
        let opened_in = lock(&self.residency.engines).get(tab_id).copied();
        let there = engine.is_running() && opened_in.is_none_or(|opened| opened == engine.process_generation());
        if there || !engine.answers_later() || self.residency.is_hibernated(tab_id) {
            return;
        }
        let Some((workspace_id, _)) = self.find_tab(tab_id) else { return };
        {
            let mut entries = lock(&self.residency.tabs);
            let entry = entries.entry(tab_id.to_owned()).or_default();
            entry.state = TabResidency::Hibernated { failed: false };
            entry.blockers.clear();
        }
        self.page_closed(&workspace_id, tab_id);
        self.change_tab(&workspace_id, tab_id, |tab| tab.crashed = false);
    }

    /// [`Self::wake_tab`] for an async caller: a tab without a page gets one on another thread.
    pub(super) async fn wake_tab_off_thread(self: &Arc<Self>, tab_id: &str) -> Result<(), String> {
        self.give_up_lost_page(tab_id);
        let (service, tab) = (Arc::clone(self), tab_id.to_owned());
        if !self.residency.is_hibernated(tab_id) {
            return self.wake_tab(tab_id, false).map_err(|error| error.to_string());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || drop(tx.send(service.wake_tab(&tab, false))));
        rx.await.map_err(|_| "Browser action failed.".to_owned())?.map_err(|error| error.to_string())
    }

    /// Open the address of a hibernated tab in a new page. The caller holds the tab's gate.
    fn open_hibernated(&self, tab_id: &str, wait: bool) -> Result<(), BrowserEngineError> {
        let found = self.find_tab(tab_id);
        let profile_id = found.as_ref().map(|(_, tab)| tab.profile_id.clone()).unwrap_or_default();
        let begun = self.deleting.begun(&profile_id);
        let opened = match found {
            Some((workspace_id, tab)) => {
                self.show_loading(&workspace_id, tab_id);
                self.open_page_again(&workspace_id, &tab, wait).map(|look| (workspace_id.clone(), look)).inspect_err(
                    |error| {
                        self.change_tab(&workspace_id, tab_id, |tab| {
                            tab.loading = false;
                            tab.error = Some(error.to_string());
                        });
                    },
                )
            }
            None => Err(BrowserEngineError::CommandFailed(format!("Browser tab {tab_id} not found."))),
        };
        let now = self.residency.now();
        let mut stopped = false;
        if let Some(entry) = lock(&self.residency.tabs).get_mut(tab_id) {
            entry.in_flight = false;
            stopped = std::mem::take(&mut entry.stopped);
            match opened {
                Ok(_) => entry.state.done(ResidencyStep::Wake),
                Err(_) => entry.state.refused(ResidencyStep::Wake, now),
            }
        }
        let (workspace_id, look) = opened?;
        if stopped {
            drop(self.engine().stop_load(tab_id));
            self.change_tab(&workspace_id, tab_id, |tab| tab.loading = false);
        }
        match self.find_tab(tab_id) {
            // What the person changed while the page opened.
            Some((_, tab)) if self.look_of(&tab) != look => {
                self.dress_page(&tab);
            }
            Some(_) => {}
            // It closed after its page was dressed, and may have counted as still opening then.
            None => self.close_late_page(tab_id, &profile_id, begun),
        }
        Ok(())
    }

    fn open_page_again(
        &self,
        workspace_id: &str,
        tab: &BrowserTab,
        wait: bool,
    ) -> Result<PageLook, BrowserEngineError> {
        self.deleting.refuse(&tab.profile_id)?;
        let preview = self.begin_preview_navigation(workspace_id, Some(&tab.url))?;
        self.crash_recovery.navigation_started(&tab.id, &tab.url);
        let begun = self.deleting.begun(&tab.profile_id);
        let engine = self.engine();
        let info = self.in_session(&tab.profile_id, || {
            engine.restore_page(UserAction::explicit(), workspace_id, &tab.id, &tab.profile_id, &tab.url, wait)
        });
        if let Some(preview) = preview {
            preview.release();
        }
        let info = info?;
        // The tab closed while its page opened.
        let Some((_, tab)) = self.find_tab(&tab.id) else {
            self.close_late_page(&tab.id, &tab.profile_id, begun);
            return Err(BrowserEngineError::CommandFailed(format!("Browser tab {} not found.", tab.id)));
        };
        self.page_opened(&tab.id);
        self.commit_preview_consumer(workspace_id, &tab.id, &info.url);
        let look = self.dress_page(&tab);
        if wait {
            self.change_tab(workspace_id, &tab.id, |tab| {
                tab.loading = false;
                if !info.title.trim().is_empty() {
                    tab.title.clone_from(&info.title);
                }
            });
            // Fold in what the load reported, so a caller that reads the tab next sees this page.
            self.apply_engine_page_updates(workspace_id);
        }
        Ok(look)
    }

    fn look_of(&self, tab: &BrowserTab) -> PageLook {
        PageLook {
            slot: lock(&self.residency.slots).get(&tab.id).copied(),
            viewport: tab.viewport.clone(),
            zoom: tab.zoom,
            appearance: tab.appearance,
            muted: tab.muted,
            visible: tab.visible == Some(true),
        }
    }

    /// Give a new page the tab's size, viewport, zoom, colours, sound and visibility.
    fn dress_page(&self, tab: &BrowserTab) -> PageLook {
        let engine = self.engine();
        let look = self.look_of(tab);
        if let Some((width, height, scale)) = look.slot {
            drop(engine.resize(&tab.id, width, height, scale));
        }
        drop(engine.set_page_state(
            &tab.id,
            (tab.viewport.mode != BrowserViewportMode::Fill).then_some(&tab.viewport),
            ((tab.zoom - 1.0).abs() > f64::EPSILON).then_some(tab.zoom),
            (tab.appearance != BrowserAppearance::System).then_some(tab.appearance),
            tab.muted.then_some(true),
        ));
        // The new page starts shown and throttled. A lease (picture in picture, a recording) that is
        // taken or ends while this is sent may reach the engine first, so what is so now goes last.
        let mut sent = None;
        loop {
            let throttled = self.background_throttling(&tab.id);
            if sent == Some(throttled) {
                return look;
            }
            drop(engine.set_tab_scheduling(&tab.id, Some(look.visible), Some(throttled)));
            sent = Some(throttled);
        }
    }

    /// Resize the engine surface for `tab_id`.
    pub fn resize_tab(&self, tab_id: &str, width: f32, height: f32, scale: f32) -> Result<(), BrowserEngineError> {
        lock(&self.residency.slots).insert(tab_id.to_owned(), (width, height, scale));
        if self.residency.is_hibernated(tab_id) {
            return Ok(());
        }
        self.engine().resize(tab_id, width, height, scale)
    }
}

impl SidecarBrowserEngine {
    /// [`BrowserEngine::tab_step`] over the engine's `freeze_page`, `thaw_page`, `hibernate_page`
    /// and `drop_frame`.
    pub(super) fn sidecar_tab_step(
        &self,
        tab_id: &str,
        step: ResidencyStep,
    ) -> Result<Vec<String>, BrowserEngineError> {
        let params = serde_json::json!({ "tabId": tab_id });
        let method = match step {
            ResidencyStep::DropSnapshot => {
                lock(&self.frames).remove(tab_id);
                return self.notify("drop_frame", params).map(|()| Vec::new());
            }
            ResidencyStep::Thaw => return self.notify("thaw_page", params).map(|()| Vec::new()),
            ResidencyStep::Freeze => "freeze_page",
            ResidencyStep::Hibernate => "hibernate_page",
            ResidencyStep::Wake => {
                return Err(BrowserEngineError::CommandFailed("A closed page is opened with its address.".to_owned()));
            }
        };
        if !self.is_running() {
            return Err(BrowserEngineError::CommandFailed("The browser engine is not running.".to_owned()));
        }
        let reply = self.rpc(method, params)?;
        if reply.get("done").and_then(serde_json::Value::as_bool) == Some(true) {
            if step == ResidencyStep::Hibernate {
                self.forget_page(tab_id);
            }
            return Ok(Vec::new());
        }
        let reasons = reply.get("blockers").and_then(serde_json::Value::as_array);
        let reasons: Vec<String> =
            reasons.into_iter().flatten().filter_map(serde_json::Value::as_str).map(str::to_owned).collect();
        // Refused without a reason: not a yes.
        Ok(if reasons.is_empty() { vec!["unknown".to_owned()] } else { reasons })
    }

    /// Everything the engine said about a page that is gone.
    pub(super) fn forget_page(&self, tab_id: &str) {
        lock(&self.frames).remove(tab_id);
        lock(&self.find_states).remove(tab_id);
        lock(&self.page_updates).remove(tab_id);
        lock(&self.favicons).remove(tab_id);
        lock(&self.guest_events).remove(tab_id);
        lock(&self.nav_events).remove(tab_id);
    }

    /// [`BrowserEngine::restore_page`].
    pub(super) fn sidecar_restore_page(
        &self,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: &str,
        wait: bool,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        self.forget_page(tab_id);
        self.open_page(workspace_id, tab_id, profile_id, Some(url), wait)
    }
}
