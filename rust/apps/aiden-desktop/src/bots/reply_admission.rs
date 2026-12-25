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
    /// Calls that run side by side renew the admission one after the other.
    renewing: Mutex<()>,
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
            renewing: Mutex::new(()),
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
        if self.current().revalidate_before_effect().is_ok() {
            return Ok(());
        }
        let _one_at_a_time = self.renewing.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.current();
        let Err(refused) = before.revalidate_before_effect() else { return Ok(()) };
        if refused.classification != BotRuntimeAuthorityFailure::CapabilityChanged || self.lock().is_none() {
            return Err(refused.message);
        }
        let Ok(next) = (self.admit)() else { return Err(refused.message) };
        let mut held = self.lock();
        if held.is_none()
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn authority(folders: &[&str], change: impl Fn(&mut Value)) -> BotRuntimeEffectiveAuthority {
        let folder = |id: &&str| {
            json!({
                "id": id, "label": id, "path": format!("/tmp/{id}"), "access": "read",
                "identity": { "device": "1", "inode": id }, "exactFingerprint": id
            })
        };
        let mut value = json!({
            "audienceId": "owner", "botId": "bot-a", "chatId": "bot-a", "accessMode": "custom",
            "botPolicy": { "revision": folders.len().to_string(), "epoch": "e" },
            "chatPolicy": { "mode": "inherit", "revision": "1", "epoch": "e" },
            "catalogRevision": folders.len().to_string(),
            "provider": {
                "sourceProviderId": "p", "sourceModelId": "m", "connectionFingerprint": "c",
                "providerExactFingerprint": "p", "modelFingerprint": "m", "modelExactFingerprint": "m"
            },
            "files": {
                "mode": "folders", "botHome": true,
                "approvedLocations": folders.iter().map(folder).collect::<Vec<_>>()
            },
            "shell": { "enabled": false }, "connections": [], "skills": [], "otherCapabilities": [],
            "managedHome": {
                "botId": "bot-a", "workspaceId": "w", "createdAt": 1, "incarnation": { "device": "1", "inode": "2" }
            },
            "workingDirectory": "/tmp/bot"
        });
        change(&mut value);
        serde_json::from_value(value).expect("an authority")
    }

    /// rust-only: a reply goes on only when folders were added and nothing else is different
    #[test]
    fn only_added_folders_let_a_reply_go_on() {
        let same = |_: &mut Value| {};
        let before = authority(&["papers"], same);
        assert!(only_more_folders(&before, &authority(&["papers", "photos"], same)));
        assert!(only_more_folders(&before, &authority(&["photos", "papers"], same)));
        assert!(!only_more_folders(&before, &authority(&["papers"], same)), "the change is somewhere else");
        assert!(!only_more_folders(&before, &authority(&["photos", "music"], same)), "one was taken away");
        let changes: [fn(&mut Value); 5] = [
            |next| next["files"]["approvedLocations"][0]["identity"]["inode"] = json!("9"),
            |next| next["shell"]["enabled"] = json!(true),
            |next| next["accessMode"] = json!("full"),
            |next| next["provider"]["connectionFingerprint"] = json!("other"),
            |next| next["chatPolicy"]["revision"] = json!("2"),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            assert!(!only_more_folders(&before, &authority(&["papers", "photos"], change)), "change {index}");
        }
    }
}
