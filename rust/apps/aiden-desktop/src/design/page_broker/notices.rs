//! What happened on the live pages, waiting for the canvas to hear it.
//!
//! A page posts messages as fast as it likes. What it says is only ever its own loss: the other
//! pages' events, its own load and its end are kept whatever it posts.

use std::collections::{HashMap, VecDeque};

use aiden_design_core::app_frame_events::DesignAppFrameEvent;

/// Notices of one kind and page waiting for the canvas; past it the page loses its oldest one.
const MAX_WAITING: usize = 4_096;

/// Something the canvas's frame should see.
#[derive(Clone, Debug)]
pub enum PageNotice {
    /// The iframe's `load` event.
    Load { tab_id: String },
    /// A `message` event from the iframe's window.
    Message { tab_id: String, origin: String, data: aiden_json::Value },
    /// The page's process died.
    Gone { tab_id: String },
    /// `designCanvas:appFrame`.
    AppFrame(DesignAppFrameEvent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Message,
    Load,
    Gone,
    AppFrame,
}

impl PageNotice {
    /// Whose notice it is: the page's tab, or the frame main speaks of.
    fn source(&self) -> (Kind, &str) {
        match self {
            Self::Message { tab_id, .. } => (Kind::Message, tab_id),
            Self::Load { tab_id } => (Kind::Load, tab_id),
            Self::Gone { tab_id } => (Kind::Gone, tab_id),
            Self::AppFrame(
                DesignAppFrameEvent::Blocked { frame_id, .. }
                | DesignAppFrameEvent::NavigationRefused { frame_id, .. }
                | DesignAppFrameEvent::NavigationRestore { frame_id, .. }
                | DesignAppFrameEvent::DialogSuppressed { frame_id, .. }
                | DesignAppFrameEvent::LoadFailed { frame_id, .. },
            ) => (Kind::AppFrame, frame_id),
        }
    }
}

/// The notices, oldest first.
#[derive(Default)]
pub(super) struct PageNotices {
    waiting: VecDeque<PageNotice>,
    counts: HashMap<(Kind, String), usize>,
}

impl PageNotices {
    pub(super) fn push(&mut self, notice: PageNotice) {
        let (kind, page) = notice.source();
        let count = self.counts.entry((Kind::Message, String::new())).or_default();
        if *count < MAX_WAITING {
            *count += 1;
        } else if let Some(oldest) = self.waiting.iter().position(|_| kind == kind && !page.is_empty()) {
            self.waiting.remove(oldest);
        }
        self.waiting.push_back(notice);
    }

    pub(super) fn take(&mut self) -> Vec<PageNotice> {
        self.counts.clear();
        self.waiting.drain(..).collect()
    }
}
