//! Design frame navigation guard (`main/services/design-canvas/frame-navigation.ts`).
//!
//! Once a subframe has navigated to an `aiden-design:` page, it may only navigate to other pages
//! on that same `aiden-design:` host.

use std::collections::HashSet;
use std::sync::Mutex;

use aiden_design_core::url::DESIGN_SCHEME;
use url::Url;

/// The parts of a frame the navigation guard reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedFrame {
    /// Frame tree node identifier.
    pub frame_tree_node_id: i64,
    /// Current frame URL (empty if uncommitted or unreadable).
    pub url: String,
}

/// One navigation event to inspect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameNavigation {
    /// Target URL.
    pub url: String,
    /// Whether this navigation targets the main frame.
    pub is_main_frame: bool,
    /// Frame performing the navigation, if known.
    pub frame: Option<GuardedFrame>,
}

fn design_host(raw: &str) -> Option<String> {
    let prefix = format!("{DESIGN_SCHEME}:");
    if !raw.to_ascii_lowercase().starts_with(&prefix) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    let Some(host) = parsed.host_str() else {
        // JS `new URL("aiden-design:foo").host` is `""` (non-null), which still pins the frame.
        return Some(String::new());
    };
    let lower = host.to_ascii_lowercase();
    match parsed.port() {
        Some(port) => Some(format!("{lower}:{port}")),
        None => Some(lower),
    }
}

/// Pins every subframe that has shown an `aiden-design:` page to its initial grant host.
#[derive(Debug, Default)]
pub struct DesignFrameNavigationGuard {
    design_frames: Mutex<HashSet<i64>>,
}

impl DesignFrameNavigationGuard {
    /// Create a new empty guard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `navigation` is permitted.
    pub fn allows(&self, navigation: &FrameNavigation) -> bool {
        if navigation.is_main_frame {
            return true;
        }
        let Some(frame) = &navigation.frame else {
            return true;
        };
        let target = design_host(&navigation.url);
        let current = design_host(&frame.url);
        let mut design_frames = match self.design_frames.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if current.is_none() && !design_frames.contains(&frame.frame_tree_node_id) {
            if target.is_some() {
                design_frames.insert(frame.frame_tree_node_id);
            }
            return true;
        }
        let Some(target_host) = target else {
            return false;
        };
        let Some(current_host) = current else {
            // Still on its way to its first page: nothing of the workspace runs in it yet.
            return true;
        };
        target_host == current_host
    }

    /// The window's own document changed, and with it every frame.
    pub fn reset(&self) {
        match self.design_frames.lock() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
    }

    /// Whether a frame has shown a design page (the v1 pin applies to it).
    pub fn has(&self, frame_tree_node_id: i64) -> bool {
        match self.design_frames.lock() {
            Ok(guard) => guard.contains(&frame_tree_node_id),
            Err(poisoned) => poisoned.into_inner().contains(&frame_tree_node_id),
        }
    }
}
