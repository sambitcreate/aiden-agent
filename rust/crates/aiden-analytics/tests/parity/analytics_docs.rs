//! port-of: main/services/analytics/analytics-docs.test.ts

use std::collections::BTreeSet;

use aiden_analytics::AnalyticsEventName;
use aiden_analytics::events::EXCEPTION_EVENT;
use aiden_testkit::repo_file;

fn section<'a>(doc: &'a str, start_heading: &str, end_heading: &str) -> &'a str {
    let start = doc.find(start_heading).unwrap_or_else(|| panic!("docs/analytics.md is missing {start_heading}"));
    let end = doc[start..]
        .find(end_heading)
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("docs/analytics.md is missing {end_heading} after {start_heading}"));
    &doc[start..end]
}

fn rows(text: &str) -> Vec<Vec<String>> {
    text.split('\n')
        .filter(|line| line.starts_with("| ") && !line.starts_with("| ---") && !line.starts_with("| Event"))
        .map(|line| {
            let cells: Vec<&str> = line.split('|').collect();
            cells[1..cells.len().saturating_sub(1)].iter().map(|cell| cell.trim().to_owned()).collect()
        })
        .collect()
}

fn backticked(cell: &str) -> Vec<String> {
    cell.split('`').skip(1).step_by(2).filter(|token| !token.is_empty()).map(str::to_owned).collect()
}

/// ts: docs/analytics.md documents exactly the registry's events
#[test]
fn docs_analytics_md_documents_exactly_the_registrys_events() {
    let doc = repo_file("docs/analytics.md");
    let registry: BTreeSet<String> = AnalyticsEventName::ALL.iter().map(|e| e.as_str().to_owned()).collect();
    let normal_tables: BTreeSet<String> = rows(section(&doc, "## What is sent", "## Crash reports"))
        .iter()
        .filter_map(|cells| backticked(cells.first().map_or("", String::as_str)).into_iter().next())
        .collect();
    let crash_tables: BTreeSet<String> = rows(section(&doc, "## Crash reports", "## What is never sent"))
        .iter()
        .filter_map(|cells| {
            backticked(cells.get(1).map_or("", String::as_str)).into_iter().find(|token| !token.contains(':'))
        })
        .collect();

    let documented: BTreeSet<String> = normal_tables
        .iter()
        .cloned()
        .chain(crash_tables.iter().filter(|event| registry.contains(*event)).cloned())
        .collect();
    assert_eq!(documented, registry, "documented events and the registry must match in both directions");

    for event in &crash_tables {
        assert!(
            event == EXCEPTION_EVENT || registry.contains(event),
            "crash table documents {event}, which is neither $exception nor a registry event"
        );
    }
    assert_eq!(EXCEPTION_EVENT, "$exception");
    assert!(crash_tables.contains(EXCEPTION_EVENT), "the crash table must document $exception");
    assert!(crash_tables.contains("app_crashed"), "the crash table must document app_crashed");
    assert!(!normal_tables.contains(EXCEPTION_EVENT), "$exception belongs to the crash table only");
}
