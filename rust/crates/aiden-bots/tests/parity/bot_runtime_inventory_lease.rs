//! port-of: main/services/bot-runtime-inventory-lease.test.ts

use aiden_bots::runtime_inventory_lease::{
    BotRuntimeInventoryLeaseInvalidError, BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation,
    FreshLeaseReadError, read_under_fresh_bot_runtime_inventory_lease,
};

fn assert_mutation_aborts(mutation: BotRuntimeInventoryMutation) {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let revision = registry.revision();
    let lease = registry.acquire();
    assert_eq!(registry.active_count(), 1);

    registry.invalidate(mutation);
    assert_ne!(registry.revision(), revision);

    assert!(lease.signal().aborted());
    assert!(lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
    assert_eq!(registry.active_count(), 0);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn settings_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::Settings);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn provider_configuration_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::ProviderConfiguration);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn provider_credential_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::ProviderCredential);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn mcp_configuration_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::McpConfiguration);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn mcp_credential_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::McpCredential);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn skill_configuration_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::SkillConfiguration);
}

/// ts: ${mutation} publication aborts an active Bot inventory lease
#[test]
fn skill_content_publication_aborts_an_active_bot_inventory_lease() {
    assert_mutation_aborts(BotRuntimeInventoryMutation::SkillContent);
}

/// ts: a changed discovered-skill/catalog fingerprint aborts old work but not its baseline
#[test]
fn a_changed_discovered_skill_catalog_fingerprint_aborts_old_work_but_not_its_baseline() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    registry.publish_fingerprint("bot:bot-a", "catalog-v1");
    let lease = registry.acquire();

    registry.publish_fingerprint("bot:bot-a", "catalog-v1");
    lease.assert_current().unwrap();
    registry.publish_fingerprint("bot:bot-a", "catalog-v2");

    assert!(lease.signal().aborted());
    assert!(lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
}

/// ts: a controlled publication lets the next fresh snapshot establish a new baseline
#[test]
fn a_controlled_publication_lets_the_next_fresh_snapshot_establish_a_new_baseline() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    registry.publish_fingerprint("bot:bot-a", "catalog-v1");
    registry.invalidate(BotRuntimeInventoryMutation::Settings);
    let next = registry.acquire();
    registry.publish_fingerprint("bot:bot-a", "catalog-v2");
    next.assert_current().unwrap();
}

/// ts: release is idempotent and removes the inventory lease
#[test]
fn release_is_idempotent_and_removes_the_inventory_lease() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let lease = registry.acquire();
    lease.release();
    lease.release();
    assert_eq!(registry.active_count(), 0);
    assert!(lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
}

/// ts: a fresh-lease read retries a mid-read fence and returns a still-held current lease
#[test]
fn a_fresh_lease_read_retries_a_mid_read_fence_and_returns_a_still_held_current_lease() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let mut reads = 0usize;
    let (lease, value) = read_under_fresh_bot_runtime_inventory_lease(
        &registry,
        |_| -> Result<String, FreshLeaseReadError<&str>> {
            reads += 1;
            if reads == 1 {
                registry.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
            }
            Ok(format!("snapshot-{reads}"))
        },
        3,
    )
    .unwrap();
    assert_eq!(value, "snapshot-2");
    lease.assert_current().unwrap();
    assert_eq!(registry.active_count(), 1);
    lease.release();
}

/// ts: a fresh-lease read gives up after bounded fences and does not retry other failures
#[test]
fn a_fresh_lease_read_gives_up_after_bounded_fences_and_does_not_retry_other_failures() {
    let registry = BotRuntimeInventoryLeaseRegistry::new();
    let mut reads = 0usize;
    let err = read_under_fresh_bot_runtime_inventory_lease(
        &registry,
        |_| -> Result<(), FreshLeaseReadError<&str>> {
            reads += 1;
            registry.invalidate(BotRuntimeInventoryMutation::McpCredential);
            Ok(())
        },
        3,
    )
    .err()
    .unwrap();
    assert_eq!(err, FreshLeaseReadError::Invalidated(BotRuntimeInventoryLeaseInvalidError));
    assert_eq!(reads, 3);
    assert_eq!(registry.active_count(), 0);

    reads = 0;
    let err2 = read_under_fresh_bot_runtime_inventory_lease(
        &registry,
        |_| -> Result<(), FreshLeaseReadError<&str>> {
            reads += 1;
            Err(FreshLeaseReadError::Read("catalog unavailable"))
        },
        3,
    )
    .err()
    .unwrap();
    assert_eq!(err2, FreshLeaseReadError::Read("catalog unavailable"));
    assert_eq!(reads, 1);
    assert_eq!(registry.active_count(), 0);
}
