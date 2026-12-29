//! The design canvas's live pages: the `<iframe>` of every live File, App and Component frame.
//!
//! A node says which iframe React would mount (`iframe()`); this host runs one engine page for it
//! ([`aiden_browser::design_page`]), draws it into the node through
//! [`LivePages`](aiden_feature_design_mode::nodes::live_pages::LivePages), and carries what the
//! browser does for React: the `load` event, `postMessage` both ways, a new `src`, the pointer,
//! the wheel and the keyboard of an entered frame. [`DesignPageBroker`] decides what a page may
//! request and where it may go.
//!
//! Like [`crate::html_guests`], every call that can wait for the engine runs in order on one
//! worker thread, and an engine that cannot run here leaves a sentence in the frame.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_browser::design_page::{BRIDGE_NONCE_PLACEHOLDER, DesignPage, DesignPageKind, DesignPageMessage};
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EngineInput};
use aiden_design_canvas::app_frames::app_bridge_source::app_bridge_injection;
use aiden_design_core::app_frame_events::DesignAppFrameEvent;
use aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell;
use aiden_feature_design_mode::frame_helpers::frame_snapshots::SnapshotScheme;
use aiden_feature_design_mode::nodes::live_pages::PageInput;
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{Mods, NativeSurface, Phase, Tx};

use super::ipc::DesignWakeFn;
use super::page_broker::{DesignPageBroker, PageNotice};
use super::runtime::new_uuid;

/// The most device pixels a page is drawn at before its picture is scaled up instead.
const MAX_PIXELS: f32 = 4_000_000.0;
/// How often a page is opened before its frame says that it cannot be. The engine loses a page to a
/// busy computer or to its own process ending, and nothing but the person would ask for it again.
const OPEN_TRIES: u32 = 3;
/// How often an open page's newest picture is looked for.
const FRAME_INTERVAL: Duration = Duration::from_millis(33);

type Job = Box<dyn FnOnce() + Send>;

/// `postMessage(payload, origin)` from a node to its page.
pub type FramePost = (String, aiden_json::Value, Option<String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    File,
    App,
    Component,
}

/// The iframe a node wants mounted now.
struct Wanted {
    kind: FrameKind,
    frame_id: String,
    /// React's key of the iframe: another one is another element.
    key: String,
    name: String,
    title: String,
    src: String,
    /// Counts assignments of the same `src`.
    navigation: u64,
    sandbox: String,
    allow: String,
    referrer_policy: String,
    dark: bool,
    entered: bool,
    /// CSS size of the page.
    size: (f32, f32),
}

struct Page {
    kind: FrameKind,
    tab_id: String,
    key: String,
    src: String,
    navigation: u64,
    /// CSS width, CSS height and device scale.
    size: (f32, f32, f32),
    dark: bool,
    entered: bool,
    surface: NativeSurface,
    picture: u64,
    /// The engine process it opened in; `None` while it is opening.
    generation: Option<u64>,
    /// Which try to open it this is, from 1.
    try_number: u32,
}

/// A page that could not open or died: it stays down until the iframe asks to load again.
struct Down {
    key: String,
    src: String,
    navigation: u64,
}

impl Down {
    fn is_for(&self, want: &Wanted) -> bool {
        want.key == self.key && want.src == self.src && want.navigation == self.navigation
    }
}

struct Opened {
    frame_id: String,
    tab_id: String,
    generation: u64,
    error: Option<BrowserEngineError>,
}

/// Runs the live pages of one window's canvas.
pub struct DesignPageHost {
    broker: Arc<DesignPageBroker>,
    wake: Option<DesignWakeFn>,
    engine: Option<Arc<dyn BrowserEngine>>,
    pages: HashMap<String, Page>,
    down: HashMap<String, Down>,
    /// The tries that failed for a page that is about to be opened again.
    failed_tries: HashMap<String, (Down, u32)>,
    /// Iframe names that were already admitted once; their next page needs a new admission.
    opened_names: HashSet<String>,
    opened: Arc<Mutex<Vec<Opened>>>,
    worker: Option<std::sync::mpsc::Sender<Job>>,
    /// Aiden's own ports as the engine last heard them.
    own_ports: HashSet<u16>,
}

impl std::fmt::Debug for DesignPageHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesignPageHost").field("pages", &self.pages.len()).finish_non_exhaustive()
    }
}

fn origin_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok().map(|u| u.origin().ascii_serialization())
}

/// The address without its version, so a saved file reloads its page in place.
fn file_key(src: &str) -> String {
    src.split(['?', '#']).next().unwrap_or(src).to_owned()
}

fn wanted_pages(shell: &DesignCanvasShell) -> Vec<Wanted> {
    let mut wanted = Vec::new();
    for node in shell.file_nodes.values() {
        let Some(spec) = node.iframe() else { continue };
        wanted.push(Wanted {
            kind: FrameKind::File,
            key: file_key(&spec.src),
            frame_id: spec.frame_id,
            name: String::new(),
            title: spec.title,
            src: spec.src,
            navigation: 0,
            sandbox: spec.sandbox,
            allow: String::new(),
            referrer_policy: spec.referrer_policy,
            dark: spec.color_scheme == "dark",
            entered: !spec.pointer_events_none,
            size: (spec.width_px as f32, spec.height_px as f32),
        });
    }
    for node in shell.app_nodes.values() {
        let Some(spec) = node.iframe() else { continue };
        wanted.push(Wanted {
            kind: FrameKind::App,
            key: format!("{}:{}", spec.instance_id, spec.name),
            frame_id: spec.frame_id,
            name: spec.name,
            title: spec.title,
            src: spec.src,
            navigation: spec.navigation,
            sandbox: spec.sandbox,
            allow: spec.allow,
            referrer_policy: spec.referrer_policy,
            dark: spec.color_scheme == "dark",
            entered: spec.entered_attr,
            size: (spec.width as f32, spec.height as f32),
        });
    }
    for node in shell.component_nodes.values() {
        let Some(spec) = node.iframe() else { continue };
        wanted.push(Wanted {
            kind: FrameKind::Component,
            key: spec.name.clone(),
            frame_id: spec.frame_id,
            name: spec.name,
            title: spec.title,
            src: spec.src,
            navigation: spec.navigation,
            sandbox: spec.sandbox,
            allow: spec.allow,
            referrer_policy: spec.referrer_policy,
            // React gives a component's iframe no `color-scheme` of its own: it takes Aiden's.
            dark: shell.live_feedback.scheme() == SnapshotScheme::Dark,
            entered: spec.entered_attr,
            size: (spec.width as f32, spec.height as f32),
        });
    }
    wanted.retain(|w| w.size.0 >= 1.0 && w.size.1 >= 1.0 && !w.name.is_empty() | (w.kind == FrameKind::File));
    wanted
}

/// One picture pixel per point, or two when the page shows at more than half its size, as a
/// Retina window would draw it.
fn device_scale(size: (f32, f32), shown: Option<(f32, f32)>) -> f32 {
    let shown_share = shown.map_or(0.0, |s| s.0 / size.0);
    if shown_share > 0.5 && size.0 * size.1 * 4.0 <= MAX_PIXELS { 2.0 } else { 1.0 }
}

pub(crate) fn modifier_bits(mods: Mods) -> u32 {
    u32::from(mods.shift)
        | u32::from(mods.ctrl) << 1
        | u32::from(mods.alt) << 2
        | u32::from(mods.logo || (cfg!(target_os = "macos") && mods.cmd)) << 3
}

impl DesignPageHost {
    pub fn new(broker: Arc<DesignPageBroker>, wake: Option<DesignWakeFn>) -> Self {
        Self {
            broker,
            wake,
            engine: None,
            pages: HashMap::new(),
            down: HashMap::new(),
            failed_tries: HashMap::new(),
            opened_names: HashSet::new(),
            opened: Arc::default(),
            worker: None,
            own_ports: HashSet::new(),
        }
    }

    /// The engine tab drawing `frame_id`, once it is open.
    pub fn tab_id(&self, frame_id: &str) -> Option<&str> {
        self.pages.get(frame_id).filter(|p| p.generation.is_some()).map(|p| p.tab_id.as_str())
    }

    /// Runs `job` on the worker after every job queued before it (here, if no thread can start).
    fn enqueue(&mut self, job: Job) {
        if self.worker.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<Job>();
            let spawned = std::thread::Builder::new()
                .name("aiden-design-pages".to_owned())
                .spawn(move || rx.into_iter().for_each(|job| job()));
            if spawned.is_ok() {
                self.worker = Some(tx);
            }
        }
        match &self.worker {
            Some(worker) => {
                if let Err(returned) = worker.send(job) {
                    (returned.0)();
                }
            }
            None => job(),
        }
    }

    fn on_engine(&mut self, call: impl FnOnce(&dyn BrowserEngine) + Send + 'static) {
        if let Some(engine) = self.engine.clone() {
            self.enqueue(Box::new(move || call(engine.as_ref())));
        }
    }

    fn tell(&mut self, message: DesignPageMessage) {
        self.on_engine(move |engine| drop(engine.design_page_message(&message)));
    }

    fn close(&mut self, shell: &DesignCanvasShell, frame_id: &str) {
        shell.stores.live_pages.detach(frame_id);
        if let Some(page) = self.pages.remove(frame_id) {
            self.broker.close(&page.tab_id);
            self.on_engine(move |engine| drop(engine.close_page(&page.tab_id)));
        }
    }

    /// Closes every page: the canvas is gone, or shows another chat.
    pub fn close_all(&mut self, shell: &DesignCanvasShell) {
        let frames: Vec<String> = self.pages.keys().cloned().collect();
        for frame_id in frames {
            self.close(shell, &frame_id);
        }
        self.down.clear();
        self.failed_tries.clear();
        self.opened_names.clear();
        drop(self.broker.take_notices());
    }

    fn open(&mut self, shell: &DesignCanvasShell, want: Wanted) {
        let Some(engine) = self.engine.clone() else { return };
        let failed = self.failed_tries.remove(&want.frame_id).filter(|(failed, _)| failed.is_for(&want));
        // An address is admitted once per mount. A page that died asks again under the same name.
        let again = want.kind != FrameKind::File && !self.opened_names.insert(want.name.clone());
        let tab_id = format!("design-page-{}", new_uuid());
        let scale = device_scale(want.size, shell.stores.live_pages.size(&want.frame_id));
        let (width, height) = want.size;
        self.broker.open(&tab_id, &want.name);
        let page = DesignPage {
            tab_id: tab_id.clone(),
            kind: if want.kind == FrameKind::File { DesignPageKind::File } else { DesignPageKind::App },
            title: want.title,
            src: want.src.clone(),
            name: want.name.clone(),
            sandbox: want.sandbox,
            allow: want.allow,
            referrer_policy: want.referrer_policy,
            color_scheme: if want.dark { "dark" } else { "light" }.to_owned(),
            width,
            height,
            scale,
            secret: format!("{}{}", new_uuid(), new_uuid()),
            // A design file carries its bridge in its own markup.
            bridge: (want.kind != FrameKind::File).then(|| app_bridge_injection(BRIDGE_NONCE_PLACEHOLDER)),
            own_ports: self.broker.own_ports().into_iter().collect(),
            document: None,
        };
        let (opened, wake) = (Arc::clone(&self.opened), self.wake.clone());
        let (frame, tab) = (want.frame_id.clone(), tab_id.clone());
        let broker = Arc::clone(&self.broker);
        self.enqueue(Box::new(move || {
            // Pages open one after another. An admission lasts for seconds, not for that queue.
            if again || !broker.awaits(&page.name) {
                broker.expect_again(&page.name, &page.src);
            }
            let error = engine.create_design_page(&page).err();
            let generation = engine.process_generation();
            opened.lock().unwrap_or_else(PoisonError::into_inner).push(Opened {
                frame_id: frame,
                tab_id: tab,
                generation,
                error,
            });
            if let Some(wake) = wake {
                wake();
            }
        }));
        self.pages.insert(
            want.frame_id,
            Page {
                kind: want.kind,
                tab_id,
                key: want.key,
                src: want.src,
                navigation: want.navigation,
                size: (width, height, scale),
                dark: want.dark,
                entered: false,
                surface: NativeSurface::new(),
                picture: 0,
                generation: None,
                try_number: failed.map_or(1, |(_, tries)| tries + 1),
            },
        );
    }

    /// `frame_id`'s page cannot be shown: its card (or the frame) says so until it loads again.
    fn take_down(&mut self, shell: &mut DesignCanvasShell, frame_id: &str, sentence: &str) {
        let Some(page) = self.pages.get(frame_id) else { return };
        let down = Down { key: page.key.clone(), src: page.src.clone(), navigation: page.navigation };
        let kind = page.kind;
        self.close(shell, frame_id);
        self.down.insert(frame_id.to_owned(), down);
        match kind {
            FrameKind::App => {
                if let Some(node) = shell.app_nodes.get_mut(frame_id) {
                    node.page_gone(sentence);
                }
            }
            FrameKind::Component => shell.note_load_failed(frame_id, sentence),
            FrameKind::File => shell.stores.live_pages.say(frame_id, Some(sentence.to_owned())),
        }
    }

    fn frame_of(&self, tab_id: &str) -> Option<(String, FrameKind)> {
        self.pages.iter().find(|(_, page)| page.tab_id == tab_id).map(|(id, page)| (id.clone(), page.kind))
    }

    fn hear(&mut self, shell: &mut DesignCanvasShell, notice: PageNotice, tx: &mut Tx) {
        match notice {
            PageNotice::Load { tab_id } => {
                let Some((id, kind)) = self.frame_of(&tab_id) else { return };
                match kind {
                    FrameKind::File => {
                        if let Some(node) = shell.file_nodes.get_mut(&id) {
                            node.on_iframe_load_tx(tx);
                        }
                    }
                    FrameKind::App => {
                        if let Some(node) = shell.app_nodes.get_mut(&id) {
                            node.on_iframe_load_tx(tx);
                        }
                    }
                    FrameKind::Component => {
                        if let Some(node) = shell.component_nodes.get_mut(&id) {
                            node.on_iframe_load_tx(tx);
                        }
                    }
                }
            }
            PageNotice::Message { tab_id, origin, data } => {
                let Some((id, kind)) = self.frame_of(&tab_id) else { return };
                match kind {
                    FrameKind::File => {
                        if let Some(node) = shell.file_nodes.get_mut(&id) {
                            let window = node.iframe_window_id();
                            node.receive_message(window, &data);
                            node.schedule_timers(tx);
                        }
                    }
                    FrameKind::App => {
                        if let Some(node) = shell.app_nodes.get_mut(&id) {
                            let window = node.iframe_window_id();
                            node.receive_bridge_message_tx(&origin, window, data, tx);
                        }
                    }
                    FrameKind::Component => {
                        if let Some(node) = shell.component_nodes.get_mut(&id) {
                            let window = node.iframe_window_id();
                            node.receive_message_tx(&origin, window, &data, tx);
                        }
                    }
                }
            }
            PageNotice::AppFrame(event) => {
                let (DesignAppFrameEvent::Blocked { frame_id, .. }
                | DesignAppFrameEvent::NavigationRefused { frame_id, .. }
                | DesignAppFrameEvent::NavigationRestore { frame_id, .. }
                | DesignAppFrameEvent::DialogSuppressed { frame_id, .. }
                | DesignAppFrameEvent::LoadFailed { frame_id, .. }) = &event;
                let frame_id = frame_id.clone();
                if let Some(node) = shell.app_nodes.get_mut(&frame_id) {
                    node.receive_main_event_tx(event, tx);
                } else if let Some(node) = shell.component_nodes.get_mut(&frame_id) {
                    node.receive_main_event_tx(event, tx);
                }
            }
            PageNotice::Gone { tab_id } => {
                if let Some((id, _)) = self.frame_of(&tab_id) {
                    self.take_down(shell, &id, "The page stopped working.");
                }
            }
        }
    }

    fn deliver(&mut self, frame_id: &str, input: PageInput) {
        use crate::html_guests::key_name_and_text;
        let Some(page) = self.pages.get(frame_id).filter(|p| p.entered && p.generation.is_some()) else { return };
        let (tab, (width, height, _)) = (page.tab_id.clone(), page.size);
        match input {
            PageInput::Move { x, y } => self.on_engine(move |engine| {
                drop(engine.post_input(
                    &tab,
                    EngineInput::Mouse {
                        kind: "move",
                        x: x * width,
                        y: y * height,
                        button: "left",
                        modifiers: 0,
                        clicks: 0,
                    },
                ));
            }),
            PageInput::Press { phase, x, y, clicks } => {
                let kind = match phase {
                    Phase::Down => "down",
                    Phase::Move => "move",
                    Phase::Up => "up",
                };
                let clicks = clicks.clamp(1, 3) as i32;
                self.on_engine(move |engine| {
                    drop(engine.post_input(
                        &tab,
                        EngineInput::Mouse { kind, x: x * width, y: y * height, button: "left", modifiers: 0, clicks },
                    ));
                });
            }
            PageInput::Wheel { x, y, dx, dy, mods } => self.on_engine(move |engine| {
                let (dx, dy) = (dx.round() as i32, dy.round() as i32);
                drop(engine.post_input(
                    &tab,
                    EngineInput::Wheel { x: x * width, y: y * height, dx, dy, modifiers: modifier_bits(mods) },
                ));
            }),
            PageInput::Key { key, mods, down } => {
                let (name, text) = key_name_and_text(&key);
                // A shortcut types nothing.
                let text = text.filter(|_| down && !(mods.cmd || mods.ctrl));
                self.on_engine(move |engine| {
                    let kind = if down { "down" } else { "up" };
                    drop(engine.post_input(
                        &tab,
                        EngineInput::Key { kind, key: &name, text: text.as_deref(), modifiers: modifier_bits(mods) },
                    ));
                });
            }
        }
    }

    fn settle_opened(&mut self, shell: &mut DesignCanvasShell) -> bool {
        let opened = std::mem::take(&mut *self.opened.lock().unwrap_or_else(PoisonError::into_inner));
        let changed = !opened.is_empty();
        for done in opened {
            let Some(page) = self.pages.get_mut(&done.frame_id).filter(|p| p.tab_id == done.tab_id) else { continue };
            match done.error {
                None => {
                    page.generation = Some(done.generation);
                    shell.stores.live_pages.attach(&done.frame_id, page.surface.clone());
                }
                Some(error) => {
                    let failed = Down { key: page.key.clone(), src: page.src.clone(), navigation: page.navigation };
                    let tries = page.try_number;
                    if tries < OPEN_TRIES && !matches!(error, BrowserEngineError::SidecarUnavailable(_)) {
                        self.close(shell, &done.frame_id);
                        self.failed_tries.insert(done.frame_id, (failed, tries));
                    } else {
                        self.take_down(shell, &done.frame_id, &format!("The page could not be opened. {error}"));
                    }
                }
            }
        }
        changed
    }

    /// Brings the pages in line with what the canvas mounts, and carries events and input.
    /// Returns whether anything the canvas draws changed.
    pub fn tick(
        &mut self,
        shell: &mut DesignCanvasShell,
        engine: &Arc<dyn BrowserEngine>,
        active: bool,
        posts: Vec<FramePost>,
        tx: &mut Tx,
    ) -> bool {
        let wanted = if active { wanted_pages(shell) } else { Vec::new() };
        if wanted.is_empty() && self.pages.is_empty() && self.down.is_empty() {
            return false;
        }
        if !self.engine.as_ref().is_some_and(|e| Arc::ptr_eq(e, engine)) {
            self.close_all(shell);
            self.broker.serve(engine, self.wake.clone());
            self.engine = Some(Arc::clone(engine));
        }
        if let Err(error) = engine.availability() {
            for want in &wanted {
                shell.stores.live_pages.say(&want.frame_id, Some(format!("Live pages cannot run here. {error}")));
            }
            return false;
        }
        let mut changed = self.settle_opened(shell);

        // What the pages said, first: it may change what the canvas mounts.
        let notices = self.broker.take_notices();
        if !notices.is_empty() {
            for notice in notices {
                self.hear(shell, notice, tx);
            }
            shell.settle_page_answers();
            shell.sync_effects();
            changed = true;
        }
        let wanted = if active { wanted_pages(shell) } else { Vec::new() };

        // Pages whose iframe left, was replaced, or lived in an engine process that ended.
        let (generation, running) = (engine.process_generation(), engine.is_running());
        let gone: Vec<String> = self
            .pages
            .iter()
            .filter(|(id, page)| {
                let kept = wanted.iter().any(|w| w.frame_id == **id && w.key == page.key);
                !kept || page.generation.is_some_and(|g| !running || g != generation)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.close(shell, &id);
            changed = true;
        }
        self.down.retain(|id, down| {
            let stays = wanted.iter().any(|w| w.frame_id == *id && down.is_for(w));
            if !stays {
                shell.stores.live_pages.say(id, None);
            }
            stays
        });

        self.failed_tries.retain(|id, _| wanted.iter().any(|w| w.frame_id == *id));

        for want in wanted {
            if self.down.contains_key(&want.frame_id) {
                continue;
            }
            let shown = shell.stores.live_pages.size(&want.frame_id);
            let Some(page) = self.pages.get_mut(&want.frame_id) else {
                self.open(shell, want);
                changed = true;
                continue;
            };
            let tab_id = page.tab_id.clone();
            let mut messages = Vec::new();
            if page.src != want.src || page.navigation != want.navigation {
                page.src.clone_from(&want.src);
                page.navigation = want.navigation;
                messages.push(DesignPageMessage::Navigate { tab_id: tab_id.clone(), src: want.src });
            }
            if page.dark != want.dark {
                page.dark = want.dark;
                messages.push(DesignPageMessage::ColorScheme { tab_id: tab_id.clone(), dark: want.dark });
            }
            if page.entered != want.entered {
                page.entered = want.entered;
                messages.push(DesignPageMessage::Focus { tab_id: tab_id.clone(), focused: want.entered });
            }
            let size = (want.size.0, want.size.1, device_scale(want.size, shown));
            let resize = size != page.size;
            page.size = size;
            if let Some(frame) = engine.latest_frame_if_changed(&tab_id, Some(page.picture).filter(|id| *id > 0))
                && frame.frame_id > page.picture
                && frame.width > 0
                && frame.height > 0
            {
                let expected = (frame.width as usize) * (frame.height as usize) * 4;
                if frame.bgra.len() >= expected {
                    let bytes = ByteFrame {
                        width: frame.width,
                        height: frame.height,
                        format: Format::Bgra,
                        color: ColorInfo::default(),
                        planes: [frame.bgra[..expected].to_vec(), Vec::new()],
                    };
                    if page.surface.push_bytes(bytes, frame.frame_id).is_ok() {
                        page.picture = frame.frame_id;
                        changed = true;
                    }
                }
            }
            if resize {
                self.on_engine(move |engine| drop(engine.resize(&tab_id, size.0, size.1, size.2)));
            }
            for message in messages {
                self.tell(message);
            }
        }

        if !self.pages.is_empty() {
            let own_ports = self.broker.own_ports();
            if own_ports != self.own_ports {
                let ports = own_ports.iter().copied().collect();
                self.own_ports = own_ports;
                self.tell(DesignPageMessage::OwnPorts { ports });
            }
        }
        for (frame_id, payload, origin) in posts {
            let Some(page) = self.pages.get(&frame_id) else { continue };
            // A page that has gone to another origin must not read it: the browser checks `origin`.
            let Ok(data) = serde_json::to_value(&payload) else { continue };
            let origin = origin.unwrap_or_else(|| "*".to_owned());
            self.tell(DesignPageMessage::Post { tab_id: page.tab_id.clone(), data, origin });
        }
        for (frame_id, input) in shell.stores.live_pages.take_inputs() {
            self.deliver(&frame_id, input);
        }
        if !self.pages.is_empty() {
            tx.wake_after(FRAME_INTERVAL);
        }
        changed
    }
}

impl DesignPageBroker {
    /// Whether the mount named `name` still has its admission (a design file needs none).
    fn awaits(&self, name: &str) -> bool {
        self.registry().is_none_or(|registry| registry.awaits(name))
    }

    /// Expects the same mount's page once more, if its address is still one of the workspace's.
    fn expect_again(&self, name: &str, src: &str) {
        if let Some((frame_id, token)) = aiden_design_core::app_frame::parse_app_frame_name(name)
            && let Some(origin) = origin_of(src)
            && self.knows_origin(&origin)
            && let Some(registry) = self.registry()
        {
            registry.expect_placement(&frame_id, &token, &origin);
        }
    }
}
