//! port-of: main/services/renderer-readiness-core.test.ts

use aiden_shell_core::readiness::RendererReadinessGate;

/// ts: a waiter follows reload generations instead of escaping on the obsolete document
#[test]
fn waiter_follows_generations() {
    let mut gate = RendererReadinessGate::new();
    gate.reset();
    let waiting_from = gate.generation();
    assert!(!gate.is_ready());
    gate.reset();
    assert!(gate.generation() > waiting_from);
    assert!(!gate.is_ready(), "the obsolete document's reset does not deliver");
    gate.mark_ready();
    assert!(gate.is_ready());
}

/// ts: disposal releases a waiter so window teardown cannot hang it
#[test]
fn disposal_releases_waiter() {
    let mut gate = RendererReadinessGate::new();
    gate.reset();
    assert!(!gate.is_ready());
    gate.dispose();
    assert!(gate.is_ready());
}
