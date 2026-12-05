//! Ports renderer/lib/layer-stack.ts
//!
//! One stack of the surfaces open over the page, so a key handler can ask whether something sits
//! above it instead of searching the tree. Overlays (Dialog, menus, Popover) join it while open
//! and handle their own Escape through Rune's `modal`; custom layers listen for Escape and hear
//! it only while nothing covers them. The stack is a plain value in app state (D21).

/// `LayerKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerKind {
    /// A dialog that owns the window (Dialog, AlertDialog, the command palette, onboarding).
    Modal,
    /// A DropdownMenu, ContextMenu or Select.
    Menu,
    /// A Popover.
    Popover,
    /// A custom overlay over the page, like the compact sidebar.
    Sheet,
    /// A docked surface beside the page (Quick View, tools, the Bot panel).
    Panel,
}

impl LayerKind {
    const fn tier(self) -> u8 {
        match self {
            LayerKind::Panel => 0,
            LayerKind::Sheet => 1,
            LayerKind::Menu | LayerKind::Popover | LayerKind::Modal => 2,
        }
    }

    /// `isOverlayLayer`: dialogs, menus and popovers own the keyboard while open.
    pub const fn is_overlay(self) -> bool {
        matches!(self, LayerKind::Modal | LayerKind::Menu | LayerKind::Popover)
    }
}

/// A handle to one open layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(u64);

/// `Layer`: what `hasOpenLayer`'s matcher sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub kind: LayerKind,
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
struct Entry {
    id: LayerId,
    layer: Layer,
    order: u64,
    listens: bool,
}

/// A keydown that may be an Escape for the layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EscapeKey {
    pub is_escape: bool,
    /// `isComposing`, or `keyCode === 229`: an input method's composition ends with it.
    pub composing: bool,
    /// An overlay already handled it.
    pub default_prevented: bool,
}

impl EscapeKey {
    /// A plain Escape.
    pub const ESCAPE: EscapeKey = EscapeKey { is_escape: true, composing: false, default_prevented: false };
}

/// The stack.
#[derive(Clone, Debug, Default)]
pub struct LayerStack {
    entries: Vec<Entry>,
    opened: u64,
}

impl LayerStack {
    /// No layers.
    pub fn new() -> Self {
        Self::default()
    }

    /// `openLayer(kind, { name, onEscape })`; `listens` is whether it passed `onEscape`.
    pub fn open(&mut self, kind: LayerKind, name: Option<&str>, listens: bool) -> LayerId {
        self.opened += 1;
        let id = LayerId(self.opened);
        self.entries.push(Entry {
            id,
            layer: Layer { kind, name: name.map(str::to_owned) },
            order: self.opened,
            listens,
        });
        id
    }

    /// `handle.close()`; closing again does nothing.
    pub fn close(&mut self, id: LayerId) {
        self.entries.retain(|e| e.id != id);
    }

    fn entry(&self, id: LayerId) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn covers(other: &Entry, layer: &Entry) -> bool {
        if other.id == layer.id || other.layer.kind == LayerKind::Panel {
            return false;
        }
        let above = i16::from(other.layer.kind.tier()) - i16::from(layer.layer.kind.tier());
        above > 0 || (above == 0 && other.order > layer.order)
    }

    fn uncovered(&self, layer: &Entry) -> bool {
        !self.entries.iter().any(|other| Self::covers(other, layer))
    }

    /// `handle.isTop()`: open, with nothing covering it.
    pub fn is_top(&self, id: LayerId) -> bool {
        self.entry(id).is_some_and(|e| self.uncovered(e))
    }

    /// Whether `id` is still on the stack.
    pub fn is_open(&self, id: LayerId) -> bool {
        self.entry(id).is_some()
    }

    /// `hasOpenLayer()`.
    pub fn has_open(&self) -> bool {
        !self.entries.is_empty()
    }

    /// `hasOpenLayer(match)`.
    pub fn has_open_matching(&self, matches: impl Fn(&Layer) -> bool) -> bool {
        self.entries.iter().any(|e| matches(&e.layer))
    }

    /// `hasOpenLayer((layer) => layer.kind === kind)`.
    pub fn has_open_kind(&self, kind: LayerKind) -> bool {
        self.has_open_matching(|l| l.kind == kind)
    }

    /// The listening layers an Escape reaches, newest first: uncovered ones only, and none for a
    /// composing or already handled key.
    pub fn escape_targets(&self, key: EscapeKey) -> Vec<LayerId> {
        if !key.is_escape || key.composing || key.default_prevented {
            return Vec::new();
        }
        self.entries.iter().rev().filter(|e| e.listens && self.uncovered(e)).map(|e| e.id).collect()
    }

    /// `onDocumentKeyDown`: offers the Escape to each target until `handle` returns true
    /// (`preventDefault()`); returns whether one handled it.
    pub fn dispatch_escape(&self, key: EscapeKey, mut handle: impl FnMut(LayerId) -> bool) -> bool {
        for id in self.escape_targets(key) {
            if handle(id) {
                return true;
            }
        }
        false
    }
}

/// A component's membership: joins the stack while open (`useLayer`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerSlot(Option<LayerId>);

impl LayerSlot {
    /// Joins when `open` turns true and leaves when it turns false; once per change.
    pub fn sync(&mut self, layers: &mut LayerStack, open: bool, kind: LayerKind, name: Option<&str>, listens: bool) {
        match (open, self.0) {
            (true, None) => self.0 = Some(layers.open(kind, name, listens)),
            (false, Some(id)) => {
                layers.close(id);
                self.0 = None;
            }
            _ => {}
        }
    }

    /// The layer while joined.
    pub fn id(&self) -> Option<LayerId> {
        self.0
    }

    /// `isTop()`; false while closed.
    pub fn is_top(&self, layers: &LayerStack) -> bool {
        self.0.is_some_and(|id| layers.is_top(id))
    }
}
