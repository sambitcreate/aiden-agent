//! Per-window tracked state slots: features keep their own state without adding fields to the
//! host struct. Each value lives in a [`rune::Tracked`] cell, so a region that reads a slot
//! rebuilds only when that slot is written.
//!
//! Slots are addressed by static [`Slot<T>`] handles whose dense index is assigned once per
//! process, so access is a `Vec` index with no hashing.

use std::any::{Any, type_name};
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};

use rune::Tracked;

use crate::KernelError;

const UNASSIGNED: usize = usize::MAX;
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);

/// A typed static handle for one slot. Declare one `static` per slot:
///
/// ```
/// # use aiden_kernel::Slot;
/// static SIDEBAR_SPLIT: Slot<u32> = Slot::new();
/// ```
pub struct Slot<T: 'static> {
    index: AtomicUsize,
    // `fn(T) -> T` keeps `Slot` invariant in `T` and `Send + Sync` even for `Rc` states.
    _marker: PhantomData<fn(T) -> T>,
}

impl<T: 'static> Slot<T> {
    /// A new handle (store it in a `static`).
    #[must_use]
    pub const fn new() -> Self {
        Self { index: AtomicUsize::new(UNASSIGNED), _marker: PhantomData }
    }

    /// The dense index, assigned on first use.
    pub fn index(&self) -> usize {
        let index = self.index.load(Ordering::Relaxed);
        if index != UNASSIGNED {
            return index;
        }
        let candidate = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
        match self.index.compare_exchange(UNASSIGNED, candidate, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => candidate,
            Err(existing) => existing,
        }
    }
}

impl<T: 'static> Default for Slot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: 'static> fmt::Debug for Slot<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let index = self.index.load(Ordering::Relaxed);
        f.debug_struct("Slot")
            .field("type", &type_name::<T>())
            .field("index", &(index != UNASSIGNED).then_some(index))
            .finish()
    }
}

/// A per-window table of tracked feature states.
#[derive(Default)]
pub struct StateSlots {
    entries: Vec<Option<Box<dyn Any>>>,
    count: usize,
}

impl fmt::Debug for StateSlots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateSlots").field("count", &self.count).finish()
    }
}

impl StateSlots {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `slot` with its first value.
    ///
    /// # Errors
    /// [`KernelError::DuplicateSlot`] when the slot is already registered.
    pub fn register<T: 'static>(&mut self, slot: &'static Slot<T>, value: T) -> Result<(), KernelError> {
        let index = slot.index();
        if index >= self.entries.len() {
            self.entries.resize_with(index + 1, || None);
        }
        if self.entries[index].is_some() {
            return Err(KernelError::DuplicateSlot(type_name::<T>()));
        }
        self.entries[index] = Some(Box::new(Tracked::new(value)));
        self.count += 1;
        Ok(())
    }

    fn cell<T: 'static>(&self, slot: &'static Slot<T>) -> Option<&Tracked<T>> {
        self.entries.get(slot.index())?.as_deref()?.downcast_ref::<Tracked<T>>()
    }

    /// The value, recording a tracked read.
    #[must_use]
    pub fn get<T: 'static>(&self, slot: &'static Slot<T>) -> Option<&T> {
        self.cell(slot).map(|cell| &**cell)
    }

    /// The value for writing (marks the slot changed).
    pub fn get_mut<T: 'static>(&mut self, slot: &'static Slot<T>) -> Option<&mut T> {
        let cell = self.entries.get_mut(slot.index())?.as_deref_mut()?.downcast_mut::<Tracked<T>>()?;
        Some(&mut **cell)
    }

    /// The value without recording a read (handlers, polls).
    #[must_use]
    pub fn peek<T: 'static>(&self, slot: &'static Slot<T>) -> Option<&T> {
        self.cell(slot).map(Tracked::untracked)
    }

    /// The slot's write count (for diagnosing rebuilds).
    #[must_use]
    pub fn version<T: 'static>(&self, slot: &'static Slot<T>) -> Option<u64> {
        self.cell(slot).map(Tracked::version)
    }

    /// Registered slot count.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Whether no slot is registered.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }
}
