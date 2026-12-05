//! A memory history whose Back and Forward honour leave guards
//! (TS `renderer/lib/guarded-history.ts` over TanStack's memory history).
//!
//! Push and replace navigate directly (the router consults its own blockers for those). Back and
//! Forward run every blocker in registration order with the entry they would lead to; a blocker
//! may answer later ([`BlockerDecision::Pending`]), and the traversal happens only when none
//! blocks and nothing else navigated meanwhile.

/// One history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryLocation {
    /// The pathname (with search).
    pub pathname: String,
    /// A unique key per entry (TS `state.key`).
    pub key: u64,
}

/// TS history action passed to blockers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryAction {
    /// `BACK`.
    Back,
    /// `FORWARD`.
    Forward,
}

impl HistoryAction {
    /// The TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Back => "BACK",
            Self::Forward => "FORWARD",
        }
    }
}

/// What a blocker says about a traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerDecision {
    /// Stop the traversal.
    Block,
    /// Let it continue to the next blocker.
    Allow,
    /// Decide later through [`GuardedHistory::decide`].
    Pending,
}

/// What a blocker sees.
#[derive(Debug, Clone, Copy)]
pub struct BlockerArgs<'a> {
    /// Where the history is.
    pub current: &'a HistoryLocation,
    /// Where the traversal would lead.
    pub next: &'a HistoryLocation,
    /// Back or Forward.
    pub action: HistoryAction,
}

/// A registered blocker.
pub type Blocker = Box<dyn FnMut(&BlockerArgs<'_>) -> BlockerDecision>;

/// Handle for releasing a blocker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockerId(u64);

/// Handle for a traversal waiting on a blocker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraversalId(u64);

/// The result of asking for Back or Forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraversalOutcome {
    /// The history moved (or had nowhere to go, as a plain traversal at the edge).
    Traversed,
    /// A blocker stopped it.
    Blocked,
    /// A blocker will decide later.
    Pending(TraversalId),
    /// Another navigation happened while blockers decided; the stale traversal was dropped.
    Superseded,
}

struct PendingTraversal {
    id: TraversalId,
    from_key: u64,
    delta: isize,
    action: HistoryAction,
    next: HistoryLocation,
    remaining: Vec<BlockerId>,
}

/// A memory history with guarded traversal.
pub struct GuardedHistory {
    entries: Vec<HistoryLocation>,
    index: usize,
    next_key: u64,
    blockers: Vec<(BlockerId, Blocker)>,
    next_id: u64,
    pending: Vec<PendingTraversal>,
}

impl std::fmt::Debug for GuardedHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuardedHistory")
            .field("entries", &self.entries)
            .field("index", &self.index)
            .field("blockers", &self.blockers.len())
            .finish_non_exhaustive()
    }
}

impl GuardedHistory {
    /// A history with one entry.
    #[must_use]
    pub fn new(initial: &str) -> Self {
        Self {
            entries: vec![HistoryLocation { pathname: initial.to_owned(), key: 0 }],
            index: 0,
            next_key: 1,
            blockers: Vec::new(),
            next_id: 0,
            pending: Vec::new(),
        }
    }

    /// The current entry.
    #[must_use]
    pub fn location(&self) -> &HistoryLocation {
        &self.entries[self.index.min(self.entries.len() - 1)]
    }

    /// Whether Back has an entry.
    #[must_use]
    pub const fn can_go_back(&self) -> bool {
        self.index > 0
    }

    /// Whether Forward has an entry.
    #[must_use]
    pub const fn can_go_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    fn fresh_location(&mut self, pathname: &str) -> HistoryLocation {
        let key = self.next_key;
        self.next_key += 1;
        HistoryLocation { pathname: pathname.to_owned(), key }
    }

    /// Push an entry, discarding forward entries.
    pub fn push(&mut self, pathname: &str) {
        let location = self.fresh_location(pathname);
        self.entries.truncate(self.index + 1);
        self.entries.push(location);
        self.index = self.entries.len() - 1;
    }

    /// Replace the current entry.
    pub fn replace(&mut self, pathname: &str) {
        let location = self.fresh_location(pathname);
        self.entries[self.index] = location;
    }

    /// Register a blocker (TS `history.block`).
    pub fn block(&mut self, blocker: Blocker) -> BlockerId {
        self.next_id += 1;
        let id = BlockerId(self.next_id);
        self.blockers.push((id, blocker));
        id
    }

    /// Release a blocker.
    pub fn release(&mut self, id: BlockerId) {
        self.blockers.retain(|(existing, _)| *existing != id);
    }

    /// TS `history.back()`.
    pub fn back(&mut self) -> TraversalOutcome {
        self.traverse(-1, HistoryAction::Back, false)
    }

    /// TS `history.forward()`.
    pub fn forward(&mut self) -> TraversalOutcome {
        self.traverse(1, HistoryAction::Forward, false)
    }

    /// Back or Forward with `ignoreBlocker`.
    pub fn traverse(&mut self, delta: isize, action: HistoryAction, ignore_blocker: bool) -> TraversalOutcome {
        let target = self.index.checked_add_signed(delta).and_then(|index| self.entries.get(index)).cloned();
        let Some(next) = target.filter(|_| !ignore_blocker && !self.blockers.is_empty()) else {
            self.move_by(delta);
            return TraversalOutcome::Traversed;
        };
        self.next_id += 1;
        let pending = PendingTraversal {
            id: TraversalId(self.next_id),
            from_key: self.location().key,
            delta,
            action,
            next,
            remaining: self.blockers.iter().map(|(id, _)| *id).collect(),
        };
        self.run(pending)
    }

    fn move_by(&mut self, delta: isize) {
        if let Some(index) = self.index.checked_add_signed(delta).filter(|index| *index < self.entries.len()) {
            self.index = index;
        }
    }

    fn run(&mut self, mut traversal: PendingTraversal) -> TraversalOutcome {
        while !traversal.remaining.is_empty() {
            let blocker_id = traversal.remaining.remove(0);
            let current = self.location().clone();
            let Some((_, blocker)) = self.blockers.iter_mut().find(|(id, _)| *id == blocker_id) else { continue };
            let args = BlockerArgs { current: &current, next: &traversal.next, action: traversal.action };
            match blocker(&args) {
                BlockerDecision::Block => return TraversalOutcome::Blocked,
                BlockerDecision::Allow => {}
                BlockerDecision::Pending => {
                    let id = traversal.id;
                    self.pending.push(traversal);
                    return TraversalOutcome::Pending(id);
                }
            }
        }
        if self.location().key != traversal.from_key {
            return TraversalOutcome::Superseded;
        }
        self.move_by(traversal.delta);
        TraversalOutcome::Traversed
    }

    /// Answer a pending blocker: `block` stops the traversal, otherwise the remaining blockers run.
    /// An unknown id (already settled) does nothing.
    pub fn decide(&mut self, id: TraversalId, block: bool) -> TraversalOutcome {
        let Some(position) = self.pending.iter().position(|p| p.id == id) else { return TraversalOutcome::Superseded };
        let traversal = self.pending.remove(position);
        if block {
            return TraversalOutcome::Blocked;
        }
        self.run(traversal)
    }
}
