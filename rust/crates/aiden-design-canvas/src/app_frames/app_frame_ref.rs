//! Lazy frame reference wrapper (`main/services/design-canvas/app-frames/app-frame-ref.ts`).

use std::sync::Arc;

use crate::app_frames::app_network_policy::AppFrameRef;

/// Electron `WebFrameMain`-like handle whose reads may fail when the frame is destroyed.
pub trait FrameLike: Send + Sync {
    /// Chromium frame tree node id.
    fn frame_tree_node_id(&self) -> Result<i64, String>;
    /// Parent frame, if any.
    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String>;
    /// Current URL.
    fn url(&self) -> Result<String, String>;
    /// Current origin string.
    fn origin(&self) -> Result<String, String>;
    /// Frame `name` attribute.
    fn name(&self) -> Result<String, String>;
    /// Whether this frame is detached.
    fn detached(&self) -> Result<bool, String>;
    /// Reload the frame if supported.
    fn reload(&self) -> bool {
        false
    }
}

/// An [`AppFrameRef`] that also exposes the frame's `name`.
pub trait NamedFrameRef: AppFrameRef {
    /// Frame `name` attribute (fallible for destroyed frames).
    fn name(&self) -> Result<String, String>;
}

/// Lazy [`NamedFrameRef`] wrapper around a [`FrameLike`] and the main window's main frame id.
pub struct LazyNamedFrameRef {
    frame: Arc<dyn FrameLike>,
    main_frame_id: Option<i64>,
}

/// Wrap `frame` as a lazy [`NamedFrameRef`].
pub fn app_frame_ref(frame: Arc<dyn FrameLike>, main_frame_id: Option<i64>) -> Arc<dyn NamedFrameRef> {
    Arc::new(LazyNamedFrameRef { frame, main_frame_id })
}

impl AppFrameRef for LazyNamedFrameRef {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        self.frame.frame_tree_node_id()
    }

    fn parent(&self) -> Result<Option<Arc<dyn AppFrameRef>>, String> {
        match self.frame.parent()? {
            Some(parent) => Ok(Some(Arc::new(LazyNamedFrameRef { frame: parent, main_frame_id: self.main_frame_id }))),
            None => Ok(None),
        }
    }

    fn url(&self) -> Result<String, String> {
        self.frame.url()
    }

    fn origin(&self) -> Result<String, String> {
        self.frame.origin()
    }

    fn is_main_frame(&self) -> Result<bool, String> {
        let id = self.frame.frame_tree_node_id()?;
        Ok(self.main_frame_id.is_some_and(|main_id| id == main_id))
    }
}

impl NamedFrameRef for LazyNamedFrameRef {
    fn name(&self) -> Result<String, String> {
        self.frame.name()
    }
}

/// Minimal view of a WebContents with a readable main frame id.
pub trait MainFrameOwner {
    /// Read the main frame's tree node id (fallible if destroyed).
    fn main_frame_tree_node_id(&self) -> Result<Option<i64>, String>;
}

/// The main frame's id of a web contents, or `None` when it can't be read.
pub fn main_frame_id_of(contents: Option<&dyn MainFrameOwner>) -> Option<i64> {
    contents.and_then(|c| c.main_frame_tree_node_id().ok().flatten())
}
