//! port-of: renderer/lib/slash-command-performance.test.ts

use aiden_core::{Clock, SystemClock};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_slash::catalog::{SLASH_LIMITS, SkillCatalogEntry, parse_skill_catalog};
use aiden_slash::core::{
    SlashSessionKind, SlashTriggerInput, derive_slash_session, rank_slash_results, update_slash_session_tracker,
};

use crate::mount;

fn invocation_id(index: usize) -> String {
    format!("sk1_{index:043}")
}

fn full_catalog() -> Vec<SkillCatalogEntry> {
    (0..SLASH_LIMITS.catalog_entries)
        .map(|index| {
            let source = match index % 3 {
                0 => "configured",
                1 => "workspace",
                _ => "global",
            };
            let available = index % 11 != 0;
            SkillCatalogEntry {
                invocation_id: invocation_id(index),
                name: format!("Skill {index:03}{}", "N".repeat(SLASH_LIMITS.safe_name_characters - 9)),
                description: format!("{}{index:03}", "D".repeat(SLASH_LIMITS.safe_description_characters - 3)),
                source,
                available,
                unavailable_reason: (!available).then(|| "Unavailable for this workspace.".to_owned()),
            }
        })
        .collect()
}

/// ts: opening and rendering the maximum slash catalog stays within the release latency budget
#[test]
fn opening_and_rendering_the_maximum_slash_catalog_stays_within_the_release_latency_budget() {
    let catalog = full_catalog();
    let json_catalog: Vec<aiden_json::Value> = catalog
        .iter()
        .map(|e| {
            let mut map = aiden_json::Object::new();
            map.insert("invocationId", aiden_json::Value::from(e.invocation_id.as_str()));
            map.insert("name", aiden_json::Value::from(e.name.as_str()));
            map.insert("description", aiden_json::Value::from(e.description.as_str()));
            map.insert("source", aiden_json::Value::from(e.source));
            map.insert("available", aiden_json::Value::Bool(e.available));
            if let Some(reason) = &e.unavailable_reason {
                map.insert("unavailableReason", aiden_json::Value::from(reason.as_str()));
            }
            aiden_json::Value::Object(map)
        })
        .collect();
    assert_eq!(
        parse_skill_catalog(&aiden_json::Value::Array(json_catalog)).unwrap().len(),
        SLASH_LIMITS.catalog_entries
    );

    let mut host = FakeComposerHost::new();
    // Local skills are read for the composer's workspace (`useDiscoveredSkills(workspace?.id)`).
    host.snap.active_workspace_id = Some("workspace-perf".to_owned());
    host.skills = catalog.clone();
    let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
    let t = aiden_ui::Type::at(14.0, 12.0);

    let long_query = "\u{fdfa}".repeat(SLASH_LIMITS.query_characters);
    let queries = ["", "s", "skill", "skill249", "workspace", "guidance", long_query.as_str(), "zzz"];

    let mut run_query = |query: &str| {
        let draft = format!("${query}");
        let tracker = update_slash_session_tracker(None, &draft);
        let session = derive_slash_session(&SlashTriggerInput {
            draft: &draft,
            selection_start: draft.len(),
            selection_end: draft.len(),
            composing: false,
            tracker: Some(&tracker),
        })
        .expect("skill session");
        assert_eq!(session.kind, SlashSessionKind::Skill);
        let ranked = rank_slash_results(&session.query, &catalog, session.kind, &[]).expect("ranked");
        assert!(ranked.results.len() <= SLASH_LIMITS.visible_results);
        host.state.edit = rune::TextEdit::new(&draft);
        host.state.edit.set_caret(draft.len());
        let _tree = aiden_feature_composer::slash_palette_view(&host, &p, &t);
        ranked
    };

    // Warm up before measuring.
    assert_eq!(run_query("").results.len(), SLASH_LIMITS.visible_results);

    let clock = SystemClock::new();
    let mut samples_ms = Vec::with_capacity(70);
    for iteration in 0..70 {
        let started = clock.monotonic();
        let _ = run_query(queries[iteration % queries.len()]);
        samples_ms.push(clock.monotonic().saturating_sub(started).as_secs_f64() * 1000.0);
    }
    samples_ms.sort_by(f64::total_cmp);
    let p95 = samples_ms[(samples_ms.len() * 95) / 100];
    assert!(p95 < 100.0, "slash palette p95 {p95:.2}ms exceeded the 100ms budget");

    // Also verify the mounted Rune harness renders the capped visible results with zero side effects.
    host.state.edit = rune::TextEdit::new("$");
    host.state.edit.set_caret(1);
    let h = mount(host);
    assert!(h.by_role("listbox", "Skills").is_some());
    assert_eq!(h.all_by_role("option").len(), SLASH_LIMITS.visible_results);
}

/// ts: palette opening and rendering consume cached data without side-effect imports
#[test]
fn palette_opening_and_rendering_consume_cached_data_without_side_effect_imports() {
    let mut host = FakeComposerHost::new();
    host.skills = full_catalog();
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("$skill");
    h.settle();

    assert!(h.by_role("listbox", "Skills").is_some());
    // Opening and rendering the slash palette consumes cached skills and produces zero side effects.
    assert!(h.state().sent.is_empty());
    assert!(h.state().slash_runs.is_empty());
    assert!(h.state().toasts.is_empty());
}
