//! A reply's hold on what its Bot may use, kept when the person gives the Bot one more folder.
//!
//! rust-only: main checks a reply against the access it started with (`revalidateBeforeEffect`), so "Always
//! for this folder" on the reply's own card ended the reply, although the card says it goes on. Here the
//! reply is admitted again when more folders are the only difference. Any other change still ends it.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityAdmission, BotRuntimeAuthorityFailure, BotRuntimeEffectiveAuthority,
};

type Admit = dyn Fn() -> Result<BotRuntimeAuthorityAdmission, String> + Send + Sync;
/// Counts every changed provider, key, connector, setting and skill.
type ConfigurationRevision = dyn Fn() -> u64 + Send + Sync;

/// What a reply may use, until it is released.
pub(super) struct ReplyAdmission {
    admit: Box<Admit>,
    configuration: Box<ConfigurationRevision>,
    admitted_at: u64,
    /// `None` once released.
    held: Mutex<Option<Arc<BotRuntimeAuthorityAdmission>>>,
    first: Arc<BotRuntimeAuthorityAdmission>,
}

impl ReplyAdmission {
    pub(super) fn new(
        admit: impl Fn() -> Result<BotRuntimeAuthorityAdmission, String> + Send + Sync + 'static,
        configuration: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Result<Self, String> {
        // Read first: a change while the Bot is admitted then counts as one after it.
        let admitted_at = configuration();
        let first = Arc::new(admit()?);
        Ok(Self {
            admit: Box::new(admit),
            configuration: Box::new(configuration),
            admitted_at,
            held: Mutex::new(Some(Arc::clone(&first))),
            first,
        })
    }

    /// The admission in force; the first one once the reply is over.
    pub(super) fn current(&self) -> Arc<BotRuntimeAuthorityAdmission> {
        self.lock().clone().unwrap_or_else(|| Arc::clone(&self.first))
    }

    pub(super) fn signal(&self) -> BotAbortSignal {
        self.current().signal.clone()
    }

    /// Whether the reply may take its next step.
    pub(super) fn revalidate(&self) -> Result<(), String> {
        let before = self.current();
        let Err(refused) = before.revalidate_before_effect() else { return Ok(()) };
        if refused.classification != BotRuntimeAuthorityFailure::CapabilityChanged || self.lock().is_none() {
            return Err(refused.message);
        }
        let Ok(next) = (self.admit)() else { return Err(refused.message) };
        let mut held = self.lock();
        let same_reply = held.as_ref().is_some_and(|held| Arc::ptr_eq(held, &before));
        if !same_reply
            || (self.configuration)() != self.admitted_at
            || !only_more_folders(&before.authority, &next.authority)
        {
            next.release();
            return Err(refused.message);
        }
        *held = Some(Arc::new(next));
        before.release();
        Ok(())
    }

    pub(super) fn release(&self) {
        let held = self.lock().take();
        if let Some(held) = held {
            held.release();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<BotRuntimeAuthorityAdmission>>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `next` is `before` with one or more folders added and nothing taken away or changed.
fn only_more_folders(before: &BotRuntimeEffectiveAuthority, next: &BotRuntimeEffectiveAuthority) -> bool {
    let (had, has) = (&before.files.approved_locations, &next.files.approved_locations);
    let mut same = next.clone();
    same.bot_policy = before.bot_policy.clone();
    same.catalog_revision.clone_from(&before.catalog_revision);
    same.files.approved_locations.clone_from(had);
    same == *before && has.len() > had.len() && had.iter().all(|folder| has.contains(folder))
}
