//! What a Bot's running reply was checked against changed: a provider or its key, a connector or
//! its sign-in, or a setting that gives tools (`invalidateBotRuntimeInventoryAuthority`,
//! `main/services/portable-config.ts`, `secrets.ts`, `pi-credential-store.ts`).
//!
//! The stores open before the Bots do, so they report to a [`BotInventoryChanges`], which the
//! Bots' leases follow once they exist.
//!
//! Changed skills are left out on purpose: main means running replies to carry on with the skills
//! they started with (`settings-application-effects-core.ts`).

use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use aiden_bots::runtime_inventory_publication::{
    BotPortableConfigShape, BotProviderModelCacheShape, BotSettingsAuthorityShape,
    invalidate_changed_bot_portable_authority, invalidate_changed_bot_provider_model_authority,
    invalidate_changed_bot_settings_authority,
};
use aiden_config::StoreHooks;
use aiden_json::Value;
use serde_json::Value as Json;

type StoreHook = Arc<dyn Fn(Option<&Value>, &Value) -> Result<(), aiden_fs::StoreError> + Send + Sync>;

/// Where the app's stores report such a change; heard by nobody until the Bots follow it.
#[derive(Clone, Default)]
pub struct BotInventoryChanges(Arc<Mutex<Vec<Weak<BotRuntimeInventoryLeaseRegistry>>>>);

impl BotInventoryChanges {
    /// Ends every running Bot reply that was admitted before `change`.
    pub fn note(&self, change: BotRuntimeInventoryMutation) {
        let followers: Vec<_> = {
            let mut followers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            followers.retain(|leases| leases.strong_count() > 0);
            followers.iter().filter_map(Weak::upgrade).collect()
        };
        for leases in followers {
            leases.invalidate(change);
        }
    }

    /// `leases` hear every later change.
    pub fn follow(&self, leases: &Arc<BotRuntimeInventoryLeaseRegistry>) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(leases));
    }

    /// The hook for a store of `change`s that has no more to say about them.
    pub fn hook(&self, change: BotRuntimeInventoryMutation) -> Arc<dyn Fn() + Send + Sync> {
        let changes = self.clone();
        Arc::new(move || changes.note(change))
    }

    /// `hooks` that also report changed providers, connectors, settings and model lists, before and
    /// after each write and when the file changed outside the app.
    pub fn store_hooks(&self, hooks: StoreHooks) -> StoreHooks {
        let portable = self.watch(|previous, next, note| {
            invalidate_changed_bot_portable_authority(
                previous.map(portable_shape).as_ref(),
                &portable_shape(next),
                note,
            );
        });
        let settings = self.watch(|previous, next, note| {
            invalidate_changed_bot_settings_authority(
                previous.map(settings_shape).as_ref(),
                &settings_shape(next),
                note,
            );
        });
        let models = self.watch(|previous, next, note| {
            let shape = |document| BotProviderModelCacheShape { by_provider: member(document, "byProvider") };
            invalidate_changed_bot_provider_model_authority(previous.map(shape).as_ref(), &shape(next), note);
        });
        StoreHooks {
            before_portable_external_cache_commit: Some(both(&portable, hooks.before_portable_external_cache_commit)),
            before_portable_write_publish: Some(both(&portable, hooks.before_portable_write_publish)),
            after_portable_write_publish: Some(both(&portable, hooks.after_portable_write_publish)),
            before_settings_external_cache_commit: Some(both(&settings, hooks.before_settings_external_cache_commit)),
            before_settings_write_publish: Some(both(&settings, hooks.before_settings_write_publish)),
            after_settings_write_publish: Some(both(&settings, hooks.after_settings_write_publish)),
            before_model_cache_external_commit: Some(both(&models, hooks.before_model_cache_external_commit)),
            before_model_cache_write_publish: Some(both(&models, hooks.before_model_cache_write_publish)),
            after_model_cache_write_publish: Some(both(&models, hooks.after_model_cache_write_publish)),
            ..hooks
        }
    }

    fn watch(
        &self,
        compare: impl Fn(Option<&Value>, &Value, &mut dyn FnMut(BotRuntimeInventoryMutation)) + Send + Sync + 'static,
    ) -> StoreHook {
        let changes = self.clone();
        Arc::new(move |previous, next| {
            compare(previous, next, &mut |change| changes.note(change));
            Ok(())
        })
    }
}

/// `first`, then the hook that was there already.
fn both(first: &StoreHook, then: Option<StoreHook>) -> StoreHook {
    let first = Arc::clone(first);
    Arc::new(move |previous, next| {
        first(previous, next)?;
        then.as_ref().map_or(Ok(()), |then| then(previous, next))
    })
}

fn member(document: &Value, key: &str) -> Json {
    document.get(key).map_or(Json::Null, Json::from)
}

fn portable_shape(document: &Value) -> BotPortableConfigShape {
    BotPortableConfigShape {
        providers: member(document, "providers"),
        mcp_servers: member(document, "mcpServers"),
        skills: Json::Null,
    }
}

fn settings_shape(document: &Value) -> BotSettingsAuthorityShape {
    let settings = document.get("settings");
    let flag = |key: &str| settings.and_then(|settings| settings.get(key)).and_then(Value::as_bool);
    BotSettingsAuthorityShape {
        exa_enabled: flag("exaEnabled"),
        web_search: settings.and_then(|settings| settings.get("webSearch")).map(Json::from),
        computer_use_enabled: flag("computerUseEnabled"),
        computer_use_always_allow: flag("computerUseAlwaysAllow"),
        scheduled_tasks_enabled: flag("scheduledTasksEnabled"),
    }
}
