//! Opening the Bots of a profile (`initialize` of `main/services/bot-runtime/bot-session-service.ts`),
//! which only one Aiden at a time can have.

use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{BotSessionInitReport, BotSessionService, read_pending_deletes};

/// How long [`BotSessionService::initialize_when_free`] waits before it tries again.
const INITIALIZE_AGAIN: Duration = Duration::from_secs(2);

impl BotSessionService {
    /// Startup: finish deletes a crash cut short, remove sessions of Bots that no longer exist, and
    /// report Bots with interrupted turns. Never runs a provider request.
    pub async fn initialize(&self) -> Result<BotSessionInitReport, String> {
        let _one = self.inner.initializing.lock().await;
        let mut report = BotSessionInitReport::default();
        for bot_id in read_pending_deletes(&self.inner.pending_deletes)? {
            if let Err(error) = self.delete_bot(&bot_id).await {
                self.inner.report(&bot_id, &error);
            }
        }
        if let Some(ref known_fn) = self.inner.known_bot_ids {
            let known = known_fn().await?;
            report.swept_orphans = self.inner.host.sweep_orphans(&known).await.map_err(|e| e.to_string())?;
        }
        for interrupted in self.inner.host.interrupted_bots().await.map_err(|e| e.to_string())? {
            match self.inner.publish_current(&interrupted.bot_id).await {
                Ok(_) => report.interrupted_bots.push(interrupted.bot_id),
                Err(error) => self.inner.report(&interrupted.bot_id, &error.message),
            }
        }
        // A routine that can't be cleared up says so. It never keeps the Bots closed.
        match self.end_cut_off_routines().await {
            Ok(_) => {}
            Err(error) if self.inner.is_shut_down() => return Err(error),
            Err(error) => eprintln!("aiden: routines the app was closed in could not be cleared up: {error}"),
        }
        self.inner.initialized.store(true, Ordering::SeqCst);
        Ok(report)
    }

    /// [`Self::initialize`], tried again until it succeeds: another Aiden may have the Bots for now. A
    /// new reason is reported once. `None` when the service closed first. Between tries nothing keeps
    /// the service.
    pub fn initialize_when_free(
        &self,
        report: impl Fn(&str) + Send + 'static,
    ) -> impl Future<Output = Option<BotSessionInitReport>> + Send + 'static {
        let service = self.downgrade();
        async move {
            let mut reported = None;
            loop {
                let opened = {
                    let service = service.upgrade().filter(|service| !service.inner.is_shut_down())?;
                    service.initialize().await
                };
                match opened {
                    Ok(found) => return Some(found),
                    Err(error) if reported.as_ref() != Some(&error) => {
                        report(&error);
                        reported = Some(error);
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(INITIALIZE_AGAIN).await;
            }
        }
    }

    /// Whether the Bots' sessions are this service's: it initialized, and no other Aiden has them. Until
    /// then a Bot that can't be asked says nothing about the work that waits for it.
    pub fn has_sessions(&self) -> bool {
        self.inner.initialized.load(Ordering::SeqCst) && self.inner.host.has_profile()
    }

    /// Whether another Aiden has the Bots now. Their state here says nothing then: a turn the other one runs
    /// reads as idle.
    pub fn is_held_elsewhere(&self) -> bool {
        !self.inner.is_shut_down() && !self.inner.host.has_profile()
    }
}
