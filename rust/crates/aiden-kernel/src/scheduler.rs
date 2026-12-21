//! The per-poll lifecycle: features register [`Stage`]s in one of four [`Phase`]s with optional
//! `after` edges, and [`LifecycleScheduler::resolve`] validates the table once and fixes the run
//! order. A poll then walks a fixed list of function pointers: no lookups, no allocation.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;

use crate::KernelError;

/// The four phases of one poll, in run order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// Take in what workers, timers and services finished.
    Ingest,
    /// Recompute state derived from it (deadlines, countdowns, latches).
    Derive,
    /// Drive the UI from the derived state (focus, previews, announcements).
    React,
    /// Write what changed.
    Persist,
}

impl Phase {
    /// Every phase, in run order.
    pub const ALL: [Self; 4] = [Self::Ingest, Self::Derive, Self::React, Self::Persist];
}

/// A stage's work; true when it changed something on screen.
pub type StageFn<S> = fn(&mut S, &mut rune::Tx) -> bool;

/// One stage's registration.
pub struct Stage<S> {
    /// Stage id.
    pub id: &'static str,
    /// Its phase.
    pub phase: Phase,
    /// Stages this one runs after, in the same or an earlier phase.
    pub after: Vec<&'static str>,
    /// The work.
    pub run: StageFn<S>,
}

impl<S> fmt::Debug for Stage<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stage")
            .field("id", &self.id)
            .field("phase", &self.phase)
            .field("after", &self.after)
            .finish_non_exhaustive()
    }
}

impl<S> Stage<S> {
    /// A stage of `phase`.
    #[must_use]
    pub const fn new(id: &'static str, phase: Phase, run: StageFn<S>) -> Self {
        Self { id, phase, after: Vec::new(), run }
    }

    /// Run after `other`.
    #[must_use]
    pub fn after(mut self, other: &'static str) -> Self {
        self.after.push(other);
        self
    }
}

/// The stage table and its resolved run order.
pub struct LifecycleScheduler<S> {
    stages: Vec<Stage<S>>,
    by_id: HashMap<&'static str, usize>,
    order: Vec<&'static str>,
    /// Shared so a host holding the scheduler can walk it while a stage borrows the host.
    run: Rc<[StageFn<S>]>,
}

impl<S> fmt::Debug for LifecycleScheduler<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LifecycleScheduler").field("order", &self.order).finish_non_exhaustive()
    }
}

impl<S> Default for LifecycleScheduler<S> {
    fn default() -> Self {
        Self { stages: Vec::new(), by_id: HashMap::new(), order: Vec::new(), run: Rc::new([]) }
    }
}

impl<S> LifecycleScheduler<S> {
    /// An empty scheduler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a stage. It runs only after the next [`Self::resolve`].
    ///
    /// # Errors
    /// [`KernelError::DuplicateStage`].
    pub fn register(&mut self, stage: Stage<S>) -> Result<(), KernelError> {
        if self.by_id.contains_key(stage.id) {
            return Err(KernelError::DuplicateStage(stage.id));
        }
        self.by_id.insert(stage.id, self.stages.len());
        self.stages.push(stage);
        Ok(())
    }

    /// Validate the table and fix the run order: by phase, then `after` edges, then
    /// registration order.
    ///
    /// # Errors
    /// An unknown stage, an edge onto a later phase, or a cycle.
    pub fn resolve(&mut self) -> Result<(), KernelError> {
        let n = self.stages.len();
        let mut successors: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut indegree = vec![0_usize; n];
        for (index, stage) in self.stages.iter().enumerate() {
            for other in &stage.after {
                let before =
                    *self.by_id.get(other).ok_or(KernelError::UnknownStage { stage: stage.id, after: other })?;
                if self.stages[before].phase > stage.phase {
                    return Err(KernelError::BackwardStage { stage: stage.id, after: other });
                }
                // An edge onto an earlier phase already holds.
                if self.stages[before].phase == stage.phase {
                    successors[before].push(index);
                    indegree[index] += 1;
                }
            }
        }
        // Kahn's algorithm, always taking the lowest (phase, registration index) ready stage.
        let mut ready: BTreeSet<(Phase, usize)> =
            (0..n).filter(|i| indegree[*i] == 0).map(|i| (self.stages[i].phase, i)).collect();
        let mut order = Vec::with_capacity(n);
        while let Some((_, index)) = ready.pop_first() {
            order.push(index);
            for &succ in &successors[index] {
                indegree[succ] -= 1;
                if indegree[succ] == 0 {
                    ready.insert((self.stages[succ].phase, succ));
                }
            }
        }
        if order.len() < n {
            let cycle = (0..n).filter(|i| indegree[*i] > 0).map(|i| self.stages[i].id).collect();
            return Err(KernelError::StageCycle(cycle));
        }
        self.order = order.iter().map(|i| self.stages[*i].id).collect();
        self.run = order.iter().map(|i| self.stages[*i].run).collect();
        Ok(())
    }

    /// Stage ids in run order (after [`Self::resolve`]).
    #[must_use]
    pub fn order(&self) -> &[&'static str] {
        &self.order
    }

    /// The phase of stage `id`.
    #[must_use]
    pub fn phase_of(&self, id: &str) -> Option<Phase> {
        self.by_id.get(id).map(|i| self.stages[*i].phase)
    }

    /// The resolved run list, to walk while the host is borrowed by a stage.
    #[must_use]
    pub fn run_list(&self) -> Rc<[StageFn<S>]> {
        Rc::clone(&self.run)
    }
}
