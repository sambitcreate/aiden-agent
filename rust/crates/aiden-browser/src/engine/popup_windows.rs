//! The windows a tab's page opens with a size of their own, as a sign-in does (`did-create-window`
//! in main/services/browser/service.ts). The engine makes them and keeps them to their tab's rules;
//! what is left for the host is the local preview such a window may show, whose server has to stay up
//! as long as it does, and that a tab with one open is waiting for it.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::{BrowserService, SidecarBrowserEngine};
use crate::files::BrowserFileReservation;
use crate::scheduling::lock;

/// How the engine's ids of such windows begin. No tab's id does.
const ID_PREFIX: &str = "browser-popup:";
/// More unread events than this are a page that navigates its window without end.
const UNREAD: usize = 1024;

/// What a page's own window did, by the id the engine gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupWindowEvent {
    /// The page of `tab_id` opened it.
    Opened {
        /// The window.
        popup_id: String,
        /// The tab whose page opened it.
        tab_id: String,
    },
    /// It is on its way to `url`.
    Started {
        /// The window.
        popup_id: String,
        /// Where to.
        url: String,
    },
    /// It shows `url`.
    Committed {
        /// The window.
        popup_id: String,
        /// The address.
        url: String,
    },
    /// It stopped loading.
    Stopped {
        /// The window.
        popup_id: String,
    },
    /// It is gone.
    Closed {
        /// The window.
        popup_id: String,
    },
}

impl PopupWindowEvent {
    /// A `popup_window` push event, or a `nav` one of such a window; `None` for everything else.
    pub(super) fn parse(event: &str, params: &Value) -> Option<Self> {
        let text = |name: &str| params.get(name).and_then(Value::as_str).map(str::to_owned);
        if event == "popup_window" {
            let popup_id = text("popupId")?;
            return Some(if params.get("open").and_then(Value::as_bool)? {
                Self::Opened { popup_id, tab_id: text("tabId")? }
            } else {
                Self::Closed { popup_id }
            });
        }
        let popup_id = text("tabId").filter(|id| event == "nav" && id.starts_with(ID_PREFIX))?;
        match text("kind")?.as_str() {
            "start" => Some(Self::Started { popup_id, url: text("url")? }),
            "commit" => Some(Self::Committed { popup_id, url: text("url")? }),
            "stop" => Some(Self::Stopped { popup_id }),
            _ => None,
        }
    }
}

/// Whether a `nav` event is about such a window and not about a tab.
pub(super) fn is_popup_window(id: &str) -> bool {
    id.starts_with(ID_PREFIX)
}

/// Keeps `event` until the host asks.
pub(super) fn queue(events: &Mutex<Vec<PopupWindowEvent>>, event: PopupWindowEvent) {
    let mut events = lock(events);
    if events.len() < UNREAD || matches!(event, PopupWindowEvent::Closed { .. }) {
        events.push(event);
    }
}

impl SidecarBrowserEngine {
    /// `close_popup` or `stop_popup`. Neither waits: a window that is gone needs neither.
    pub(super) fn popup_window_command(&self, method: &str, popup_id: &str) {
        drop(self.notify(method, json!({ "popupId": popup_id })));
    }
}

struct PopupWindow {
    tab_id: String,
    workspace_id: String,
    /// It has been sent somewhere.
    started: bool,
    /// The preview it is on its way to.
    pending: Option<BrowserFileReservation>,
}

impl PopupWindow {
    fn arrived(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.release();
        }
    }
}

/// The open windows, by id, and the engine process they belong to.
#[derive(Default)]
pub(super) struct PopupWindows {
    of_engine: u64,
    open: HashMap<String, PopupWindow>,
}

impl BrowserService {
    /// Follow the windows pages opened since the last call (`did-create-window`). A window on its way
    /// to a local preview, or showing one, keeps that preview's server up; one that wants to go to a
    /// preview that is over does not get there.
    pub fn follow_popup_windows(&self) {
        let engine = self.engine();
        let process = if engine.is_running() { engine.process_generation() } else { 0 };
        let ended = {
            let mut windows = lock(&self.popup_windows);
            let ended = windows.of_engine != process;
            windows.of_engine = process;
            // An engine that ended took its windows with it.
            if ended { std::mem::take(&mut windows.open) } else { HashMap::new() }
        };
        self.release_popup_windows(ended);
        for event in engine.take_popup_window_events() {
            match event {
                PopupWindowEvent::Opened { popup_id, tab_id } => match self.find_tab(&tab_id) {
                    Some((workspace_id, _)) => {
                        let window = PopupWindow { tab_id, workspace_id, started: false, pending: None };
                        lock(&self.popup_windows).open.insert(popup_id, window);
                    }
                    None => engine.close_popup_window(&popup_id),
                },
                PopupWindowEvent::Started { popup_id, url } => self.popup_window_started(&popup_id, &url),
                PopupWindowEvent::Committed { popup_id, url } => {
                    let workspace_id =
                        lock(&self.popup_windows).open.get(&popup_id).map(|window| window.workspace_id.clone());
                    if let (Some(workspace_id), Some(files)) = (workspace_id, self.files.get()) {
                        files.commit_consumer(&workspace_id, &popup_id, &url);
                    }
                    self.popup_window_arrived(&popup_id);
                }
                PopupWindowEvent::Stopped { popup_id } => self.popup_window_arrived(&popup_id),
                PopupWindowEvent::Closed { popup_id } => {
                    let closed = lock(&self.popup_windows).open.remove(&popup_id);
                    self.release_popup_windows(closed.map(|window| (popup_id, window)));
                }
            }
        }
    }

    fn popup_window_started(&self, popup_id: &str, url: &str) {
        let Some((workspace_id, first)) = lock(&self.popup_windows).open.get_mut(popup_id).map(|window| {
            let first = !std::mem::replace(&mut window.started, true);
            (window.workspace_id.clone(), first)
        }) else {
            return;
        };
        let next = self.begin_preview_navigation(&workspace_id, Some(url));
        self.popup_window_arrived(popup_id);
        match next {
            Ok(next) => {
                if let Some(window) = lock(&self.popup_windows).open.get_mut(popup_id) {
                    window.pending = next;
                }
            }
            Err(_) if first => self.engine().close_popup_window(popup_id),
            Err(_) => self.engine().stop_popup_window(popup_id),
        }
    }

    fn popup_window_arrived(&self, popup_id: &str) {
        let pending = lock(&self.popup_windows).open.get_mut(popup_id).and_then(|window| window.pending.take());
        if let Some(pending) = pending {
            pending.release();
        }
    }

    /// Whether a window `tab_id`'s page opened is still there (`openPopupCount`).
    pub fn has_popup_window(&self, tab_id: &str) -> bool {
        lock(&self.popup_windows).open.values().any(|window| window.tab_id == tab_id)
    }

    /// The tab closes, and the engine closes its windows with it.
    pub(super) fn forget_popup_windows(&self, tab_id: &str) {
        let of_tab: Vec<(String, PopupWindow)> =
            lock(&self.popup_windows).open.extract_if(|_, window| window.tab_id == tab_id).collect();
        self.release_popup_windows(of_tab);
    }

    fn release_popup_windows(&self, windows: impl IntoIterator<Item = (String, PopupWindow)>) {
        for (popup_id, mut window) in windows {
            window.arrived();
            if let Some(files) = self.files.get() {
                files.release_consumer(&popup_id);
            }
        }
    }
}
