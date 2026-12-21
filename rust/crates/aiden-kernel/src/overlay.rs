//! Overlays (menus, popovers, dialogs, sheets, toasts) as data: the host declares its layers
//! bottom-to-top, features register overlays on a layer with optional `above` edges, and
//! [`OverlayDispatcher::resolve`] validates the table once and fixes the stacking order. At
//! run time the dispatcher tracks which overlays are open, routes keys to the topmost first,
//! and dismisses the topmost on Escape, handing back where focus returns.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use crate::KernelError;

/// A layer id (for example `"popover"`, `"dialog"`, `"toast"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub &'static str);

/// Key handler for an open overlay; true when it consumed the key.
pub type OverlayKeyFn<S> = fn(&mut S, &rune::KeyEvent, &mut rune::Tx) -> bool;
/// Dismiss callback.
pub type OverlayDismissFn<S> = fn(&mut S, &mut rune::Tx);

/// One overlay's registration.
pub struct OverlayRegistration<S> {
    /// Overlay id.
    pub id: &'static str,
    /// Its layer.
    pub layer: LayerId,
    /// Overlays on the same or a lower layer that this one sits above.
    pub above: Vec<&'static str>,
    /// Key handler while open.
    pub on_key: Option<OverlayKeyFn<S>>,
    /// Called when Escape (or an outside click) dismisses it.
    pub on_dismiss: Option<OverlayDismissFn<S>>,
    /// Whether Escape dismisses it (toasts, for one, do not).
    pub dismiss_on_escape: bool,
}

impl<S> OverlayRegistration<S> {
    /// A registration on `layer` that Escape dismisses.
    #[must_use]
    pub const fn new(id: &'static str, layer: LayerId) -> Self {
        Self { id, layer, above: Vec::new(), on_key: None, on_dismiss: None, dismiss_on_escape: true }
    }

    /// Sit above `other`.
    #[must_use]
    pub fn above(mut self, other: &'static str) -> Self {
        self.above.push(other);
        self
    }

    /// Handle keys while open.
    #[must_use]
    pub fn on_key(mut self, on_key: OverlayKeyFn<S>) -> Self {
        self.on_key = Some(on_key);
        self
    }

    /// Run on dismissal.
    #[must_use]
    pub fn on_dismiss(mut self, on_dismiss: OverlayDismissFn<S>) -> Self {
        self.on_dismiss = Some(on_dismiss);
        self
    }

    /// Escape leaves it open.
    #[must_use]
    pub fn ignore_escape(mut self) -> Self {
        self.dismiss_on_escape = false;
        self
    }
}

/// An overlay Escape closed, and where focus returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dismissed {
    /// The overlay.
    pub id: &'static str,
    /// The focus id recorded when it opened.
    pub return_focus: Option<String>,
}

#[derive(Debug, Clone)]
struct Open {
    id: &'static str,
    return_focus: Option<String>,
    seq: u64,
}

/// The overlay table and the open stack.
pub struct OverlayDispatcher<S> {
    layers: Vec<LayerId>,
    registrations: Vec<OverlayRegistration<S>>,
    /// Registration index → stacking rank (bottom 0), after [`Self::resolve`].
    rank: Vec<usize>,
    by_id: HashMap<&'static str, usize>,
    open: Vec<Open>,
    seq: u64,
}

impl<S> fmt::Debug for OverlayDispatcher<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverlayDispatcher")
            .field("layers", &self.layers)
            .field("stacking", &self.stacking_order())
            .field("open", &self.open.iter().map(|o| o.id).collect::<Vec<_>>())
            .finish()
    }
}

impl<S> Default for OverlayDispatcher<S> {
    fn default() -> Self {
        Self {
            layers: Vec::new(),
            registrations: Vec::new(),
            rank: Vec::new(),
            by_id: HashMap::new(),
            open: Vec::new(),
            seq: 0,
        }
    }
}

impl<S> OverlayDispatcher<S> {
    /// An empty dispatcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare layers, bottom to top, after any already declared.
    ///
    /// # Errors
    /// [`KernelError::DuplicateLayer`].
    pub fn add_layers(&mut self, layers: &[LayerId]) -> Result<(), KernelError> {
        for layer in layers {
            if self.layers.contains(layer) {
                return Err(KernelError::DuplicateLayer(layer.0));
            }
            self.layers.push(*layer);
        }
        Ok(())
    }

    /// Register an overlay.
    ///
    /// # Errors
    /// [`KernelError::DuplicateOverlay`].
    pub fn register(&mut self, registration: OverlayRegistration<S>) -> Result<(), KernelError> {
        if self.by_id.contains_key(registration.id) {
            return Err(KernelError::DuplicateOverlay(registration.id));
        }
        self.by_id.insert(registration.id, self.registrations.len());
        self.registrations.push(registration);
        Ok(())
    }

    /// Validate the table and fix the stacking order: by layer, then `above` edges, then
    /// registration order.
    ///
    /// # Errors
    /// An unknown layer or overlay, an edge onto a higher layer, or a cycle.
    pub fn resolve(&mut self) -> Result<(), KernelError> {
        let layer_rank: HashMap<LayerId, usize> = self.layers.iter().enumerate().map(|(i, l)| (*l, i)).collect();
        let mut layer_of = Vec::with_capacity(self.registrations.len());
        for registration in &self.registrations {
            let rank = *layer_rank
                .get(&registration.layer)
                .ok_or(KernelError::UnknownLayer { overlay: registration.id, layer: registration.layer.0 })?;
            layer_of.push(rank);
        }
        // Edges `below -> above` inside one layer; cross-layer edges must already agree.
        let n = self.registrations.len();
        let mut successors: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut indegree = vec![0_usize; n];
        for (index, registration) in self.registrations.iter().enumerate() {
            for other in &registration.above {
                let below = *self
                    .by_id
                    .get(other)
                    .ok_or(KernelError::UnknownOverlay { overlay: registration.id, above: other })?;
                if layer_of[below] > layer_of[index] {
                    return Err(KernelError::BackwardEdge { overlay: registration.id, above: other });
                }
                if layer_of[below] == layer_of[index] {
                    successors[below].push(index);
                    indegree[index] += 1;
                }
            }
        }
        // Kahn's algorithm, always taking the lowest (layer, registration index) ready node.
        let mut ready: BTreeSet<(usize, usize)> =
            (0..n).filter(|i| indegree[*i] == 0).map(|i| (layer_of[i], i)).collect();
        let mut order = Vec::with_capacity(n);
        while let Some(next) = ready.pop_first() {
            let (_, index) = next;
            order.push(index);
            for &succ in &successors[index] {
                indegree[succ] -= 1;
                if indegree[succ] == 0 {
                    ready.insert((layer_of[succ], succ));
                }
            }
        }
        if order.len() < n {
            let cycle = (0..n).filter(|i| indegree[*i] > 0).map(|i| self.registrations[i].id).collect();
            return Err(KernelError::Cycle(cycle));
        }
        self.rank = vec![0; n];
        for (rank, index) in order.into_iter().enumerate() {
            self.rank[index] = rank;
        }
        Ok(())
    }

    /// Overlay ids bottom to top (after [`Self::resolve`]).
    #[must_use]
    pub fn stacking_order(&self) -> Vec<&'static str> {
        let mut ids: Vec<(usize, &'static str)> = self
            .registrations
            .iter()
            .enumerate()
            .map(|(i, r)| (self.rank.get(i).copied().unwrap_or(i), r.id))
            .collect();
        ids.sort_unstable();
        ids.into_iter().map(|(_, id)| id).collect()
    }

    fn rank_of(&self, id: &str) -> usize {
        self.by_id.get(id).and_then(|i| self.rank.get(*i)).copied().unwrap_or(0)
    }

    /// Open an overlay (reopening moves it to the top of its rank), recording where focus
    /// returns when it closes.
    ///
    /// # Errors
    /// [`KernelError::NotRegistered`].
    pub fn open(&mut self, id: &'static str, return_focus: Option<String>) -> Result<(), KernelError> {
        if !self.by_id.contains_key(id) {
            return Err(KernelError::NotRegistered(id));
        }
        self.open.retain(|o| o.id != id);
        self.seq += 1;
        self.open.push(Open { id, return_focus, seq: self.seq });
        Ok(())
    }

    /// Close an overlay the app closed itself; returns its focus target.
    pub fn close(&mut self, id: &str) -> Option<Option<String>> {
        let index = self.open.iter().position(|o| o.id == id)?;
        Some(self.open.remove(index).return_focus)
    }

    /// Whether `id` is open.
    #[must_use]
    pub fn is_open(&self, id: &str) -> bool {
        self.open.iter().any(|o| o.id == id)
    }

    /// Open overlays, topmost first.
    #[must_use]
    pub fn open_topmost_first(&self) -> Vec<&'static str> {
        let mut open: Vec<&Open> = self.open.iter().collect();
        open.sort_by_key(|o| std::cmp::Reverse((self.rank_of(o.id), o.seq)));
        open.into_iter().map(|o| o.id).collect()
    }

    /// Whether any overlay is open (focus regions do not cycle then).
    #[must_use]
    pub fn any_open(&self) -> bool {
        !self.open.is_empty()
    }

    fn registration(&self, id: &str) -> Option<&OverlayRegistration<S>> {
        self.by_id.get(id).map(|i| &self.registrations[*i])
    }

    /// The key handlers of the open overlays, topmost first, to call in turn until one consumes
    /// the key.
    #[must_use]
    pub fn key_handlers(&self) -> Vec<OverlayKeyFn<S>> {
        self.open_topmost_first().into_iter().filter_map(|id| self.registration(id).and_then(|r| r.on_key)).collect()
    }

    /// Route a key to open overlays, topmost first; true when one consumed it.
    pub fn dispatch_key(&self, state: &mut S, key: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
        self.key_handlers().into_iter().any(|on_key| on_key(state, key, tx))
    }

    /// Takes the topmost overlay Escape may close off the stack, with its dismiss callback for
    /// the caller to run.
    pub fn take_escaped(&mut self) -> Option<(Dismissed, Option<OverlayDismissFn<S>>)> {
        let id = self
            .open_topmost_first()
            .into_iter()
            .find(|id| self.registration(id).is_some_and(|r| r.dismiss_on_escape))?;
        let on_dismiss = self.registration(id).and_then(|r| r.on_dismiss);
        let return_focus = self.close(id).flatten();
        Some((Dismissed { id, return_focus }, on_dismiss))
    }

    /// Escape: dismiss the topmost overlay Escape may close.
    pub fn escape(&mut self, state: &mut S, tx: &mut rune::Tx) -> Option<Dismissed> {
        let (dismissed, on_dismiss) = self.take_escaped()?;
        if let Some(on_dismiss) = on_dismiss {
            on_dismiss(state, tx);
        }
        Some(dismissed)
    }
}
