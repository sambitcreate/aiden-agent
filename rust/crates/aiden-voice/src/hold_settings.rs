//! Transaction fencing hold-to-talk portal binding against newer Settings
//! mutations (`main/services/dictation-hold-settings.ts`).

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

/// Portal authority seam used by [`DictationHoldSettingsTransaction`].
pub trait HoldPortal {
    /// Whether the portal shortcut session is currently active.
    fn active(&self) -> bool;
    /// Request desktop portal binding for hold-to-talk.
    fn bind(&self) -> impl Future<Output = Result<(), String>>;
    /// Tear down the portal session.
    fn disable(&self) -> impl Future<Output = ()>;
}

/// Fences an explicit desktop portal bind against newer Settings mutations.
pub struct DictationHoldSettingsTransaction<P> {
    portal: P,
    revision: Rc<Cell<u64>>,
    latest_hold: Cell<bool>,
}

impl<P: HoldPortal> DictationHoldSettingsTransaction<P> {
    /// Create a transaction controller over `portal`.
    #[must_use]
    pub fn new(portal: P) -> Self {
        Self { portal, revision: Rc::new(Cell::new(0)), latest_hold: Cell::new(false) }
    }

    /// Borrow the underlying portal.
    #[must_use]
    pub const fn portal(&self) -> &P {
        &self.portal
    }

    /// Apply a hold-to-talk setting change, fencing portal bind and persistence against newer calls.
    ///
    /// # Errors
    /// Returns an error if a newer request superseded this one during setup, or if `bind` / `persist` fails.
    pub async fn apply<T, F, Fut>(&self, hold: bool, persist: F) -> Result<T, String>
    where
        F: FnOnce(Box<dyn Fn() -> bool>) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let rev = self.revision.get().wrapping_add(1);
        self.revision.set(rev);
        self.latest_hold.set(hold);
        let newly_bound = hold && !self.portal.active();
        if newly_bound {
            self.portal.bind().await?;
        }
        if rev != self.revision.get() {
            if newly_bound && !self.latest_hold.get() && self.portal.active() {
                self.portal.disable().await;
            }
            return Err("Dictation shortcut settings changed during setup.".into());
        }
        let rev_cell = Rc::clone(&self.revision);
        let is_current: Box<dyn Fn() -> bool> = Box::new(move || rev == rev_cell.get());
        let result = match persist(is_current).await {
            Ok(v) => v,
            Err(err) => {
                if newly_bound && rev == self.revision.get() {
                    self.portal.disable().await;
                }
                return Err(err);
            }
        };
        if !hold && rev == self.revision.get() {
            self.portal.disable().await;
        }
        Ok(result)
    }
}
