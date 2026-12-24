//! What a link's **Only when** lines match in a call's JSON body (`webhookMatchesFilters`).

use aiden_schedule::trigger::ScheduledTaskLinkFilter;
use aiden_schedule::triggers_runtime::webhook_matches_filters;

/// rust-only: filters read paths and numbers as JavaScript does
#[test]
fn link_filters_read_paths_and_numbers_like_javascript() {
    let body: serde_json::Value = serde_json::from_str(r#"{"n":1.0,"half":0.5,"list":["a","b"],"none":null}"#).unwrap();
    let matches = |path: &str, equals: &str| {
        webhook_matches_filters(&body, &[ScheduledTaskLinkFilter { path: path.into(), equals: equals.into() }])
    };
    assert!(matches("n", "1"));
    assert!(matches("half", "0.5"));
    assert!(matches("list.1", "b"));
    assert!(matches("list.length", "2"));
    assert!(matches("list", r#"["a","b"]"#));
    assert!(matches("none", "null"));
    assert!(matches("missing", ""), "a field that isn't there reads as empty text");
    assert!(!matches("list.01", "b"), "only a canonical index names an item");
}
