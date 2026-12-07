//! port-of: main/services/renderer-diagnostic-rate.test.ts

use aiden_analytics::renderer_diagnostics::RendererDiagnosticRateLimiter;
use aiden_json::json;

/// ts: main-owned renderer limiting caps each key and one suppression aggregate
#[test]
fn main_owned_renderer_limiting_caps_each_key_and_one_suppression_aggregate() {
    let report = json!({
        "kind": "react-caught",
        "errorType": "TypeError",
        "context": "subtree",
        "referenceId": "RD-12345678",
    });
    let report = report.as_object().unwrap();
    let mut suppressed = report.clone();
    suppressed.insert("suppressed", 10.into());
    let mut limiter = RendererDiagnosticRateLimiter::with_limits(1_000.0, 2, 4);
    assert!(limiter.admit("document", report, 0.0));
    assert!(limiter.admit("document", report, 1.0));
    assert!(!limiter.admit("document", report, 2.0));
    assert!(limiter.admit("document", &suppressed, 3.0));
    assert!(!limiter.admit("document", &suppressed, 4.0));
    assert!(limiter.admit("document", report, 1_001.0));
    limiter.clear("document");
    assert!(limiter.admit("document", report, 1_002.0));
}
