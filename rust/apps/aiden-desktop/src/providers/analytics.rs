//! Usage-data consent in the machine-local `settings.json` (`analytics` at the document root,
//! next to `settings`), the store the settings page and onboarding read through
//! (`main/services/analytics/analytics-consent.ts` + `config-store-core.ts`
//! `updateAnalyticsState`).
//!
//! v0.1 ships no analytics transport and no PostHog key: only the consent state is stored
//! ([`UsageDataView::has_key`] is false, so nothing could be sent even if consent were on).
//! Nothing here touches the network.

use std::sync::Arc;

use aiden_analytics::consent::{
    AnalyticsState, DEFAULT_ANALYTICS_STATE, disable_analytics, enable_analytics, env_disables_analytics,
    mark_notice_shown, parse_analytics_state,
};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot};
use aiden_feature_onboarding::UsageDataView;
use aiden_json::{Object, Value};
use aiden_providers::auth_flow::AuthType;

/// `provider_connected` for a built-in provider set up with an account or with a key.
pub fn report_builtin_signed_in(provider_id: &str, auth_type: AuthType) {
    let mut props = Object::new();
    props.insert("provider_id", Value::from(provider_id));
    props.insert("auth", Value::from(if auth_type == AuthType::OAuth { "oauth" } else { "key" }));
    aiden_analytics::report::report_analytics_event("provider_connected", Some(&props));
}

/// The `analytics` key at the root of `settings.json`.
pub const ANALYTICS_KEY: &str = "analytics";

/// The state stored in the `analytics` root key. A missing or damaged value reads as the default
/// (on, nothing recorded), exactly as `getAnalyticsState` does.
pub fn analytics_state(stores: &PortableConfigStores) -> AnalyticsState {
    match stores.settings.load() {
        Ok(document) => parse_analytics_state(document.get(ANALYTICS_KEY)),
        Err(_) => DEFAULT_ANALYTICS_STATE,
    }
}

/// `updateAnalyticsState`: replace the root `analytics` object and leave every other key alone.
pub(crate) fn update_analytics_state(
    stores: &PortableConfigStores,
    mutate: impl FnOnce(AnalyticsState) -> AnalyticsState,
) -> Result<AnalyticsState, String> {
    let mut written = DEFAULT_ANALYTICS_STATE;
    stores
        .settings
        .mutate(|document| {
            let Some(root) = document.as_object_mut() else {
                return Err(aiden_fs::StoreError::other("Invalid settings document."));
            };
            let next = mutate(parse_analytics_state(root.get(ANALYTICS_KEY)));
            root.insert(ANALYTICS_KEY.to_owned(), next.to_value());
            written = next;
            Ok(())
        })
        .map_err(|error| error.to_string())?;
    Ok(written)
}

/// `analytics:status` as the onboarding row and Settings → About read it. `has_key` is false in
/// v0.1 (no analytics key in the build), so the notice is never pending.
pub fn usage_data_status(stores: &PortableConfigStores, env: &EnvSnapshot) -> UsageDataView {
    // `status()`: settings that cannot be read answer "off" (never the default "on").
    let enabled = match stores.settings.load() {
        Ok(document) => parse_analytics_state(document.get(ANALYTICS_KEY)).enabled,
        Err(_) => false,
    };
    UsageDataView { enabled, env_disabled: env_disables_analytics(env), has_key: false, notice_pending: false }
}

/// `analytics:setEnabled`: switching on also answers the notice (`markNoticeShown`); switching
/// off (`turnOff`) drops the install id and `lastActiveDay`, records this version, and keeps the
/// recorded notice so re-enabling does not show it twice. The environment override does not block
/// the saved choice (it only stops sending).
pub fn set_usage_data_enabled(
    stores: &PortableConfigStores,
    version: &str,
    enabled: bool,
    now_ms: i64,
) -> Result<(), String> {
    update_analytics_state(stores, |state| {
        if enabled {
            mark_notice_shown(enable_analytics(state), now_ms)
        } else {
            AnalyticsState { last_active_day: None, last_version: Some(version.to_owned()), ..disable_analytics(state) }
        }
    })
    .map(|_| ())
    .map_err(|error| {
        eprintln!("The analytics setting could not be saved: {error}");
        "The usage data setting could not be saved.".to_owned()
    })
}

/// `analytics:markNoticeShown("ok")`: record the first sighting only.
pub fn mark_usage_notice_shown(stores: &PortableConfigStores, now_ms: i64) -> Result<(), String> {
    update_analytics_state(stores, |state| mark_notice_shown(state, now_ms)).map(|_| ())
}

/// The stored consent switch (`settings.json` → `analytics.enabled`), for tests and the settings
/// page's optimistic read. `None` when the file exists without an `analytics` object.
pub fn stored_usage_data_enabled(stores: &PortableConfigStores) -> Option<bool> {
    let document = stores.settings.load().ok()?;
    let analytics = document.get(ANALYTICS_KEY)?;
    match analytics {
        Value::Object(object) => object.get("enabled").and_then(Value::as_bool),
        _ => None,
    }
}

/// The `analytics` object as the file holds it (diagnostics and tests).
pub fn analytics_object(stores: &PortableConfigStores) -> Object {
    match stores.settings.load() {
        Ok(document) => document.get(ANALYTICS_KEY).and_then(Value::as_object).cloned().unwrap_or_default(),
        Err(_) => Object::new(),
    }
}

/// A tiny handle bundling the store, the launch environment and the clock for the hosts that
/// answer the consent calls.
#[derive(Clone)]
pub struct ConsentHandle {
    /// The profile's stores (`settings.json`).
    pub stores: Arc<PortableConfigStores>,
    /// The launch environment (`DO_NOT_TRACK`, `AIDEN_ANALYTICS`).
    pub env: EnvSnapshot,
    /// The app clock.
    pub clock: Arc<dyn Clock>,
    /// The running app version (`superProperties.app_version`, recorded when turning off).
    pub version: String,
    /// The desktop analytics service; when present, consent changes run through it so the
    /// transport starts and stops with the switch (`analytics-main.ts`).
    pub analytics: Option<Arc<aiden_analytics::AnalyticsService>>,
}

impl ConsentHandle {
    /// `analytics:status`.
    pub fn status(&self) -> UsageDataView {
        match &self.analytics {
            Some(service) => {
                let status = service.status();
                UsageDataView {
                    enabled: status.enabled,
                    env_disabled: status.env_disabled,
                    has_key: status.has_key,
                    notice_pending: status.notice_pending,
                }
            }
            None => usage_data_status(&self.stores, &self.env),
        }
    }
    /// `analytics:setEnabled`.
    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        if let Some(service) = &self.analytics {
            return service.set_enabled(enabled, None).map(|_| ()).map_err(|error| error.to_string());
        }
        set_usage_data_enabled(&self.stores, &self.version, enabled, self.clock.now_ms())
    }
    /// `analytics:markNoticeShown("ok")`.
    pub fn mark_notice_shown(&self) -> Result<(), String> {
        if let Some(service) = &self.analytics {
            return service.mark_notice_shown(None, None).map(|_| ()).map_err(|error| error.to_string());
        }
        mark_usage_notice_shown(&self.stores, self.clock.now_ms())
    }
}
