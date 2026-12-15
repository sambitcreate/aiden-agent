//! port-of: main/services/bot-runtime-inventory-publication.test.ts

use std::fs;

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use aiden_bots::runtime_inventory_publication::{
    BotPortableConfigShape, BotProviderModelCacheShape, BotSettingsAuthorityShape,
    admit_bot_after_provider_auth_preflight, invalidate_changed_bot_portable_authority,
    invalidate_changed_bot_provider_model_authority, invalidate_changed_bot_settings_authority,
    with_bot_provider_inventory_mutation,
};
use serde_json::json;
use tempfile::tempdir;

fn expect_publication_abort<F>(publish: F)
where
    F: FnOnce(&mut dyn FnMut(BotRuntimeInventoryMutation)),
{
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let lease = registry.acquire();
    let mut inv = |reason| registry.invalidate(reason);
    publish(&mut inv);
    assert!(lease.signal().aborted());
    assert!(lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
}

/// ts: settings availability publication fences active Bot work
#[test]
fn settings_availability_publication_fences_active_bot_work() {
    expect_publication_abort(|inv| {
        invalidate_changed_bot_settings_authority(
            Some(&BotSettingsAuthorityShape { computer_use_enabled: Some(true), ..Default::default() }),
            &BotSettingsAuthorityShape { computer_use_enabled: Some(false), ..Default::default() },
            inv,
        );
    });
}

/// ts: turning off Computer Use Always allow fences active Bot work
#[test]
fn turning_off_computer_use_always_allow_fences_active_bot_work() {
    expect_publication_abort(|inv| {
        invalidate_changed_bot_settings_authority(
            Some(&BotSettingsAuthorityShape {
                computer_use_enabled: Some(true),
                computer_use_always_allow: Some(true),
                ..Default::default()
            }),
            &BotSettingsAuthorityShape {
                computer_use_enabled: Some(true),
                computer_use_always_allow: Some(false),
                ..Default::default()
            },
            inv,
        );
    });
}

/// ts: every normalized Web Search route mutation fences active Bot work
#[test]
fn every_normalized_web_search_route_mutation_fences_active_bot_work() {
    let base = json!({ "enabled": true, "selection": { "mode": "auto" } });
    let prev = BotSettingsAuthorityShape { web_search: Some(base), ..Default::default() };
    expect_publication_abort(|inv| {
        invalidate_changed_bot_settings_authority(
            Some(&prev),
            &BotSettingsAuthorityShape {
                web_search: Some(json!({ "enabled": false, "selection": { "mode": "auto" } })),
                ..Default::default()
            },
            inv,
        );
    });
    expect_publication_abort(|inv| {
        invalidate_changed_bot_settings_authority(
            Some(&prev),
            &BotSettingsAuthorityShape {
                web_search: Some(json!({
                    "enabled": true,
                    "selection": { "mode": "fixed", "providerId": "exa", "credentialMode": "anonymous" }
                })),
                ..Default::default()
            },
            inv,
        );
    });
}

/// ts: provider, MCP, and configured-skill publications each fence active Bot work
#[test]
fn provider_mcp_and_configured_skill_publications_each_fence_active_bot_work() {
    let empty = BotPortableConfigShape { providers: json!([]), mcp_servers: json!([]), skills: json!([]) };
    let mut c1 = empty.clone();
    c1.providers = json!([{ "id": "provider", "kind": "openai", "label": "Provider", "baseUrl": "https://example.invalid", "needsKey": false }]);
    let mut c2 = empty.clone();
    c2.mcp_servers = json!([{ "id": "mcp", "name": "MCP", "transport": "http", "url": "https://example.invalid/mcp", "enabled": true }]);
    let mut c3 = empty.clone();
    c3.skills = json!([{ "id": "skill", "name": "Skill", "description": "Description", "instructions": "Changed instructions", "enabled": true }]);

    for next in [c1, c2, c3] {
        expect_publication_abort(|inv| {
            invalidate_changed_bot_portable_authority(Some(&empty), &next, inv);
        });
    }
}

/// ts: unchanged and first-observed config publications do not spuriously abort
#[test]
fn unchanged_and_first_observed_config_publications_do_not_spuriously_abort() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let lease = registry.acquire();
    let current = BotPortableConfigShape { providers: json!([]), mcp_servers: json!([]), skills: json!([]) };
    invalidate_changed_bot_portable_authority(Some(&current), &current, |r| registry.invalidate(r));
    invalidate_changed_bot_portable_authority(None, &current, |r| registry.invalidate(r));
    invalidate_changed_bot_settings_authority(None, &BotSettingsAuthorityShape::default(), |r| registry.invalidate(r));
    invalidate_changed_bot_settings_authority(
        Some(&BotSettingsAuthorityShape::default()),
        &BotSettingsAuthorityShape::default(),
        |r| registry.invalidate(r),
    );
    let empty_models = BotProviderModelCacheShape { by_provider: json!({}) };
    invalidate_changed_bot_provider_model_authority(Some(&empty_models), &empty_models, |r| registry.invalidate(r));
    invalidate_changed_bot_provider_model_authority(
        None,
        &BotProviderModelCacheShape { by_provider: json!({ "provider": { "models": ["chat"] } }) },
        |r| registry.invalidate(r),
    );
    lease.assert_current().unwrap();
}

/// ts: custom provider model-only publication fences active Bot work
#[test]
fn custom_provider_model_only_publication_fences_active_bot_work() {
    expect_publication_abort(|inv| {
        invalidate_changed_bot_provider_model_authority(
            Some(&BotProviderModelCacheShape { by_provider: json!({ "provider": { "models": ["old"] } }) }),
            &BotProviderModelCacheShape { by_provider: json!({ "provider": { "models": ["new"] } }) },
            inv,
        );
    });
}

/// ts: Pi provider refresh fences leases acquired during durable-to-memory publication
#[test]
fn pi_provider_refresh_fences_leases_acquired_during_durable_to_memory_publication() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let before = registry.acquire();
    let mut between = None;
    let result = with_bot_provider_inventory_mutation(
        |_| {
            assert!(before.signal().aborted());
            let b = registry.acquire();
            b.assert_current().unwrap();
            between = Some(b);
            "published"
        },
        |r| registry.invalidate(r),
    );
    assert_eq!(result, "published");
    let b = between.unwrap();
    assert!(b.signal().aborted());
    assert!(b.assert_current().unwrap_err().to_string().contains("capabilities changed"));
}

/// ts: the post-publication fence exposes the new cache before admitting current work
#[test]
fn the_post_publication_fence_exposes_the_new_cache_before_admitting_current_work() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let registry = BotRuntimeInventoryLeaseRegistry::new();

    // Simulate DataStore save with beforeWritePublish / afterWritePublish fences
    registry.invalidate(BotRuntimeInventoryMutation::Settings);
    let racing_lease = registry.acquire();
    fs::write(&path, serde_json::to_string(&json!({ "value": 1 })).unwrap()).unwrap();
    registry.invalidate(BotRuntimeInventoryMutation::Settings);
    let admitted_lease = registry.acquire();
    let admitted_read: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();

    assert!(racing_lease.signal().aborted());
    assert!(racing_lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
    admitted_lease.assert_current().unwrap();
    assert_eq!(admitted_read, json!({ "value": 1 }));
}

/// ts: expired OAuth refresh publishes before Bot admission and the first request succeeds
#[test]
fn expired_oauth_refresh_publishes_before_bot_admission_and_the_first_request_succeeds() {
    let inventory = BotRuntimeInventoryLeaseRegistry::new();
    let mut now = 1_000i64;
    let expires_at = std::cell::Cell::new(0i64);
    let refreshes = std::cell::Cell::new(0usize);

    let resolve_auth = |now_val: i64| -> String {
        if now_val >= expires_at.get() {
            inventory.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
            expires_at.set(now_val + 60_000);
            refreshes.set(refreshes.get() + 1);
            inventory.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
        }
        format!("oauth-{}", refreshes.get())
    };

    let admission = admit_bot_after_provider_auth_preflight(
        None,
        || {
            assert_eq!(resolve_auth(now), "oauth-1");
            Ok(())
        },
        || Ok(inventory.acquire()),
    )
    .unwrap();

    assert_eq!(refreshes.get(), 1);
    admission.assert_current().unwrap();
    now += 1_000;
    assert_eq!(resolve_auth(now), "oauth-1");
    admission.assert_current().unwrap();

    inventory.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
    assert!(admission.signal().aborted());
    assert!(admission.assert_current().unwrap_err().to_string().contains("capabilities changed"));
}

/// ts: an aborted initialization never admits after auth preflight
#[test]
fn an_aborted_initialization_never_admits_after_auth_preflight() {
    let signal = BotAbortSignal::new();
    let mut admissions = 0usize;
    let err = admit_bot_after_provider_auth_preflight(
        Some(&signal),
        || {
            signal.abort("cancelled");
            Ok(())
        },
        || {
            admissions += 1;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(err.contains("cancelled"));
    assert_eq!(admissions, 0);
}
