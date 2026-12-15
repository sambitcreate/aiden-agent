//! iPhone Duo display panel feeds. Port of `renderer/lib/device-duo-stream.ts`.

use std::rc::Rc;

use crate::client::stream_client::DeviceStreamStatus;
use crate::client::stream_core::DeviceScreen;
use crate::client::stream_runtime::{CanvasImage, DeviceFrameSink};

pub type DuoPanelFeedId = u32;

pub struct DuoPanelSinks {
    pub cover: Rc<dyn DeviceFrameSink>,
    pub inner: Rc<dyn DeviceFrameSink>,
    /// Invalidate captured input synchronously, before the new layout is committed.
    pub on_screen: Option<Box<dyn Fn(DeviceScreen)>>,
}

pub trait DuoFeed {
    fn start(&self);
    fn stop(&self);
}

pub trait DuoFeedEvents {
    fn on_status(&self, status: DeviceStreamStatus, detail: Option<&str>);
    fn on_unauthorized(&self);
}

/// What the parent stream client lends the panel feeds.
pub trait DuoPanelHost {
    fn screen(&self) -> Option<DeviceScreen>;
    /// The parent is a running iOS client that may own panel feeds.
    fn can_attach(&self) -> bool;
    /// The parent's flat-canvas sink; the active display always reaches it.
    fn primary(&self) -> Rc<dyn DeviceFrameSink>;
    /// Stops the parent's own video read. HID stays connected.
    fn pause_primary_video(&self);
    fn resume_primary_video(&self);
    /// A video-only client on the same host and grant. `None` is the elected active display.
    fn open_feed(
        &self,
        panel: Option<DuoPanelFeedId>,
        sink: Rc<dyn DeviceFrameSink>,
        events: Rc<dyn DuoFeedEvents>,
    ) -> Rc<dyn DuoFeed>;
    /// A panel cannot be decoded or is not served; the owner should return to the flat view.
    fn on_unavailable(&self, detail: Option<&str>);
    fn on_unauthorized(&self);
}

pub struct DuoPanelFeeds {
    host: Rc<dyn DuoPanelHost>,
    sinks: Option<Rc<DuoPanelSinks>>,
    feeds: Vec<Rc<dyn DuoFeed>>,
}

impl DuoPanelFeeds {
    pub fn new(host: Rc<dyn DuoPanelHost>) -> Self {
        Self { host, sinks: None, feeds: Vec::new() }
    }

    fn stop_feeds(&mut self) {
        for feed in &self.feeds {
            feed.stop();
        }
        self.feeds.clear();
    }

    fn start(&mut self, panels: Rc<DuoPanelSinks>) {
        self.stop_feeds();
        // Physical handoff elects a native surface. Fixed-panel encoders can keep an inactive
        // shutdown frame after election, so one active feed is used instead of a third stream.
        let use_elected = self.host.screen().is_some_and(|screen| screen.supports_physical_orientation());
        let ids: Vec<Option<DuoPanelFeedId>> = if use_elected { vec![None] } else { vec![Some(1), Some(3)] };
        let mut feeds = Vec::new();
        for id in ids {
            let sink: Rc<dyn DeviceFrameSink> = match id {
                None => self.host.primary(),
                Some(panel) => Rc::new(PanelRouteSink {
                    panel,
                    panels: panels.clone(),
                    host: self.host.clone(),
                    primary: self.host.primary(),
                }),
            };
            let events: Rc<dyn DuoFeedEvents> = Rc::new(FeedHostEvents { host: self.host.clone() });
            feeds.push(self.host.open_feed(id, sink, events));
        }
        for feed in &feeds {
            feed.start();
        }
        self.feeds = feeds;
    }

    pub fn set(&mut self, panels: Option<Rc<DuoPanelSinks>>) {
        if !self.host.can_attach() {
            return;
        }
        match (&self.sinks, &panels) {
            (None, None) => return,
            (Some(current), Some(next)) if Rc::ptr_eq(current, next) => return,
            _ => {}
        }
        if panels.is_some() && !self.host.screen().is_some_and(|screen| screen.supports_hinge_angle()) {
            return;
        }
        self.sinks = panels.clone();
        self.host.pause_primary_video();
        self.stop_feeds();
        let Some(panels) = panels else {
            self.host.resume_primary_video();
            return;
        };
        self.start(panels);
    }

    pub fn screen_changed(&mut self, previous: Option<DeviceScreen>, next: DeviceScreen) {
        if let Some(sinks) = &self.sinks
            && let Some(on_screen) = &sinks.on_screen
        {
            on_screen(next);
        }
        // A surface election can leave an existing decoder on the former encoder description.
        // Reopen only video to acquire the elected surface's seed and codec configuration.
        if self.sinks.is_some()
            && next.supports_physical_orientation()
            && previous.is_some()
            && next.screen_id != previous.and_then(|screen| screen.screen_id)
            && let Some(sinks) = self.sinks.clone()
        {
            self.start(sinks);
        }
    }

    pub fn attached(&self) -> bool {
        self.sinks.is_some()
    }

    pub fn stop(&mut self) {
        self.stop_feeds();
        self.sinks = None;
    }
}

struct PanelRouteSink {
    panel: DuoPanelFeedId,
    panels: Rc<DuoPanelSinks>,
    host: Rc<dyn DuoPanelHost>,
    primary: Rc<dyn DeviceFrameSink>,
}

impl DeviceFrameSink for PanelRouteSink {
    fn present(&self, source: &CanvasImage, width: u32, height: u32) -> bool {
        let screen = self.host.screen();
        // An inactive native LCD can emit its shutdown black frame. Retain its last useful image.
        if screen.and_then(|screen| screen.screen_id) != Some(f64::from(self.panel)) {
            return true;
        }
        let retained = if self.panel == 1 {
            self.panels.cover.present(source, width, height)
        } else {
            self.panels.inner.present(source, width, height)
        };
        let primary = self.primary.present(source, width, height);
        retained && primary
    }
}

struct FeedHostEvents {
    host: Rc<dyn DuoPanelHost>,
}

impl DuoFeedEvents for FeedHostEvents {
    fn on_status(&self, status: DeviceStreamStatus, detail: Option<&str>) {
        if status == DeviceStreamStatus::Error {
            self.host.on_unavailable(detail);
        }
    }
    fn on_unauthorized(&self) {
        self.host.on_unauthorized();
    }
}
