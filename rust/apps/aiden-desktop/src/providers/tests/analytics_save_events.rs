//! port-of: main/services/analytics/analytics-save-events.test.ts
//!
//! The custom-provider save reports `provider_connected` once for a new provider. The connector
//! case is in `aiden-chat-orchestration/tests/analytics_save_events.rs` and the desktop binding in
//! `tests/e2e/analytics_save_events.rs`.

use super::*;

/// Events this thread reports (other tests in this binary report from their own threads).
fn capture_this_thread() -> Arc<std::sync::Mutex<Vec<(String, aiden_json::Object)>>> {
    let sent: Arc<std::sync::Mutex<Vec<(String, aiden_json::Object)>>> = Arc::default();
    let sink = Arc::clone(&sent);
    let me = std::thread::current().id();
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(move |event: &str, props: Option<&aiden_json::Object>| {
            if std::thread::current().id() == me {
                sink.lock().unwrap().push((event.to_owned(), props.cloned().unwrap_or_default()));
            }
        })),
        None,
    );
    sent
}

/// ts: adding a custom provider counts once; editing it or a failed save counts nothing
#[test]
fn adding_a_custom_provider_counts_once_editing_it_or_a_failed_save_counts_nothing() {
    let _seam = crate::analytics_wiring::TEST_REPORTER_SEAM.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, services) = test_services();
    let sent = capture_this_thread();
    let mut office = custom_provider("custom-office", "https://llm.example.test/v1", true);
    office.deployment = None;
    office.label = "Office gateway".to_owned();
    save_with_key(&services, office.clone(), Some("secret-key")).unwrap();
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "provider_connected");
        assert_eq!(sent[0].1.get("provider_id"), Some(&Value::from("custom")));
        assert_eq!(sent[0].1.get("auth"), Some(&Value::from("key")));
    }

    save_with_key(&services, Provider { label: "Renamed".to_owned(), ..office.clone() }, None).unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1);

    // A save that fails (here: a model option the store refuses) counts nothing.
    let mut other = custom_provider("custom-other", "https://llm.example.test/v1", true);
    other.model_metadata = Some(BTreeMap::from([(
        "local-model".to_owned(),
        ProviderModelMetadata {
            overrides: Some(aiden_json::json!({ "contextLength": 4096, "outputLimit": 8192 })),
            ..ProviderModelMetadata::new("provider")
        },
    )]));
    save_with_key(&services, other, Some("key")).unwrap_err();
    assert_eq!(sent.lock().unwrap().len(), 1);
    aiden_analytics::report::set_analytics_reporter(None, None);
}
