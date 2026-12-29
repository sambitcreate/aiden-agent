//! port-of: renderer/shared/subagent-runs-v2.test.ts
use aiden_subagents::wire::{
    MAX_SUBAGENT_ACTIVITY_CHARS, SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY, SubagentRunSnapshot, SubagentRunStateV2,
    adapt_subagent_run_snapshot_v1_to_v2, adapt_subagent_run_snapshot_v2_to_v1, is_subagent_run_state_terminal,
    parse_subagent_history_detail_v1, parse_subagent_run_snapshot, parse_subagent_run_snapshot_v1,
    parse_subagent_run_snapshot_v2, parsed_subagent_run_snapshot_update_is_monotonic, subagent_pending_question,
    subagent_pending_question_activity, subagent_run_snapshot_update_is_monotonic, subagent_run_state_progresses,
};
use serde_json::{Value, json};

fn merge(base: Value, extra: Value) -> Value {
    let mut out = base.as_object().unwrap().clone();
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            out.remove(k);
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn v1(state: &str) -> Value {
    let active = matches!(state, "queued" | "starting" | "running");
    let base = json!({
        "version": 1,
        "runId": "run-1",
        "groupId": "group-1",
        "generationId": "generation-1",
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "reviewer",
        "label": "Review",
        "taskPreview": "Review the authority boundary.",
        "state": state,
        "startedAt": 1_000,
        "updatedAt": 2_000,
        "modelId": "test-model",
        "turns": 2,
        "tools": 3,
        "tokens": 100,
        "warnings": [],
    });
    if active {
        merge(base, json!({ "activity": "Reading workspace files" }))
    } else {
        merge(base, json!({ "finishedAt": 2_000, "terminalMarkdown": "Complete." }))
    }
}

fn v2(state: &str) -> Value {
    let v1_state = match state {
        "needs_attention" => "running",
        "stopped" => "interrupted",
        "unknown" => "failed",
        other => other,
    };
    let mut out = merge(
        v1(v1_state),
        json!({ "version": 2, "state": state, "depth": 1, "execution": "foreground", "context": "fresh", "authorityRevision": 1 }),
    );
    if state == "needs_attention" {
        out = merge(out, json!({ "activity": "Needs attention.", "finishedAt": null, "terminalMarkdown": null }));
    }
    out
}

fn to_value<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap()
}

fn parsed_v2(value: Value) -> SubagentRunSnapshot {
    SubagentRunSnapshot::V2(Box::new(parse_subagent_run_snapshot_v2(&value).expect("valid v2")))
}

/// ts: V1 parsers remain exact while the dispatcher accepts exact V2
#[test]
fn v1_parsers_remain_exact_while_the_dispatcher_accepts_exact_v2() {
    let snapshot = v2("completed");
    assert!(parse_subagent_run_snapshot_v1(&snapshot).is_none());
    assert_eq!(to_value(&parse_subagent_run_snapshot_v2(&snapshot).unwrap()), snapshot);
    assert_eq!(to_value(&parse_subagent_run_snapshot(&snapshot).unwrap()), snapshot);
    assert!(parse_subagent_run_snapshot(&merge(snapshot.clone(), json!({ "privateGrantId": "grant-1" }))).is_none());
    assert!(parse_subagent_run_snapshot(&merge(snapshot, json!({ "version": 3 }))).is_none());
}

/// ts: V1 migration preserves terminal presentation and interrupts active evidence
#[test]
fn v1_migration_preserves_terminal_presentation_and_interrupts_active_evidence() {
    let terminal = adapt_subagent_run_snapshot_v1_to_v2(&parse_subagent_run_snapshot_v1(&v1("completed")).unwrap());
    let terminal = terminal.expect("adapted");
    assert_eq!(terminal.state, SubagentRunStateV2::Completed);
    assert_eq!(terminal.authority_revision, 0);
    assert_eq!(to_value(&terminal.execution), json!("foreground"));
    assert_eq!(to_value(&terminal.context), json!("fresh"));
    assert_eq!(to_value(&adapt_subagent_run_snapshot_v2_to_v1(&terminal).unwrap()), v1("completed"));

    let active =
        adapt_subagent_run_snapshot_v1_to_v2(&parse_subagent_run_snapshot_v1(&v1("running")).unwrap()).unwrap();
    assert_eq!(active.state, SubagentRunStateV2::Interrupted);
    assert_eq!(active.finished_at, Some(active.updated_at));
}

/// ts: projection provenance is optional, closed, cloned, and preserved across adapters
#[test]
fn projection_provenance_is_optional_closed_cloned_and_preserved_across_adapters() {
    let notices = json!(["task_truncated", "report_truncated", "display_filtered"]);
    let source = merge(v1("completed"), json!({ "projectionNotices": notices }));
    let parsed_v1 = parse_subagent_run_snapshot_v1(&source).unwrap();
    assert_eq!(to_value(&parsed_v1.projection_notices), notices);
    // Rust values are owned: the parsed list is a fresh allocation, never the source array.

    let projected_v2 = adapt_subagent_run_snapshot_v1_to_v2(&parsed_v1).unwrap();
    assert_eq!(to_value(&projected_v2.projection_notices), notices);
    assert_eq!(adapt_subagent_run_snapshot_v2_to_v1(&projected_v2).unwrap(), parsed_v1);
    assert!(
        parse_subagent_run_snapshot_v2(&merge(v2("completed"), json!({ "projectionNotices": ["not_a_notice"] })))
            .is_none()
    );
}

/// ts: recorded child model and effort are optional, validated, and survive adapters
#[test]
fn recorded_child_model_and_effort_are_optional_validated_and_survive_adapters() {
    let legacy = parse_subagent_run_snapshot_v1(&v1("completed")).expect("legacy");
    assert!(to_value(&legacy).get("providerId").is_none());
    assert!(to_value(&legacy).get("thinkingLevel").is_none());
    assert!(parse_subagent_run_snapshot_v2(&v2("completed")).is_some());

    let recorded = merge(
        v2("completed"),
        json!({ "providerId": "anthropic", "modelId": "claude-haiku", "thinkingLevel": "low", "modelSelection": "requested" }),
    );
    let parsed = parse_subagent_run_snapshot(&recorded);
    let Some(SubagentRunSnapshot::V2(parsed)) = parsed else { panic!("expected v2") };
    assert_eq!(parsed.provider_id.as_deref(), Some("anthropic"));
    assert_eq!(parsed.thinking_level.as_deref(), Some("low"));
    assert_eq!(to_value(&parsed.model_selection), json!("requested"));
    let as_v1 = adapt_subagent_run_snapshot_v2_to_v1(&parsed).unwrap();
    assert_eq!(as_v1.thinking_level.as_deref(), Some("low"));
    assert_eq!(
        to_value(&parse_subagent_run_snapshot_v1(&to_value(&as_v1)).unwrap().model_selection),
        json!("requested")
    );

    // `GENERATION_THINKING_LEVELS` (renderer/shared/generation-thinking.ts:1).
    for (level, known) in [("off", true), ("max", true), ("minimal", false), ("ultra", false)] {
        let run = merge(recorded.clone(), json!({ "thinkingLevel": level }));
        assert_eq!(parse_subagent_run_snapshot(&run).is_some(), known, "{level}");
    }
    assert!(parse_subagent_run_snapshot(&merge(recorded.clone(), json!({ "modelSelection": "guessed" }))).is_none());
    assert!(parse_subagent_run_snapshot(&merge(recorded, json!({ "providerId": "" }))).is_none());
}

/// ts: V2 lifecycle-only states project through the unchanged V1 parser
#[test]
fn v2_lifecycle_only_states_project_through_the_unchanged_v1_parser() {
    let attention = parse_subagent_run_snapshot_v2(&v2("needs_attention")).unwrap();
    let attention_v1 = adapt_subagent_run_snapshot_v2_to_v1(&attention).unwrap();
    assert_eq!(to_value(&attention_v1.state), json!("running"));
    assert_eq!(attention_v1.activity.as_deref(), Some("Needs attention."));

    let stopped = parse_subagent_run_snapshot_v2(&v2("stopped")).unwrap();
    let stopped_v1 = adapt_subagent_run_snapshot_v2_to_v1(&stopped).unwrap();
    assert_eq!(to_value(&stopped_v1.state), json!("interrupted"));
    assert!(parse_subagent_run_snapshot_v1(&to_value(&stopped_v1)).is_some());
}

/// ts: V2 lineage and retry identities are exact and non-self-referential
#[test]
fn v2_lineage_and_retry_identities_are_exact_and_non_self_referential() {
    assert!(parse_subagent_run_snapshot_v2(&merge(v2("completed"), json!({ "parentRunId": "run-parent" }))).is_none());
    assert!(
        parse_subagent_run_snapshot_v2(&merge(v2("completed"), json!({ "depth": 2, "parentRunId": "run-1" })))
            .is_none()
    );
    assert!(
        parse_subagent_run_snapshot_v2(&merge(
            v2("completed"),
            json!({ "depth": 2, "parentRunId": "run-parent", "retryOfRunId": "run-prior" })
        ))
        .is_some()
    );
    assert!(parse_subagent_run_snapshot_v2(&merge(v2("completed"), json!({ "retryOfRunId": "run-1" }))).is_none());
}

/// ts: needs-attention activity carries the pending question and stays bounded
#[test]
fn needs_attention_activity_carries_the_pending_question_and_stays_bounded() {
    let attention = v2("needs_attention");
    assert!(parse_subagent_run_snapshot_v2(&attention).is_some());
    let missing = merge(attention.clone(), json!({ "activity": null }));
    assert!(parse_subagent_run_snapshot_v2(&missing).is_none());

    let question = "Which branch should I rebase onto: main or release/2.4?";
    let asking = parse_subagent_run_snapshot_v2(&merge(attention.clone(), json!({ "activity": question }))).unwrap();
    assert_eq!(asking.activity.as_deref(), Some(question));
    assert_eq!(subagent_pending_question("needs_attention", asking.activity.as_deref()).as_deref(), Some(question));
    let as_v1 = adapt_subagent_run_snapshot_v2_to_v1(&asking).unwrap();
    assert_eq!(to_value(&as_v1.state), json!("running"));
    assert_eq!(as_v1.activity.as_deref(), Some(question));

    assert!(
        parse_subagent_run_snapshot_v2(&merge(attention.clone(), json!({ "activity": "x".repeat(10_000) }))).is_none()
    );
    assert!(
        parse_subagent_run_snapshot_v2(&merge(
            attention,
            json!({ "activity": "Use key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCD?" })
        ))
        .is_none()
    );
}

/// ts: pending question falls back to generic copy only when no text exists
#[test]
fn pending_question_falls_back_to_generic_copy_only_when_no_text_exists() {
    assert_eq!(subagent_pending_question("needs_attention", Some("Needs attention.")), None);
    assert_eq!(subagent_pending_question("running", Some("Approve the push?")), None);
    assert_eq!(subagent_pending_question("needs_attention", None), None);

    // `undefined` and `42` are both non-strings in TS; Rust models that as `None`.
    for empty in [None, None, Some(""), Some("   \n\t  ")] {
        assert_eq!(subagent_pending_question_activity(empty), SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY);
    }
    assert_eq!(
        subagent_pending_question_activity(Some("Approve   writing\nto package.json?\r\n")),
        "Approve writing to package.json?"
    );
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// ts: pending question activity is truncated at a word boundary and parses
#[test]
fn pending_question_activity_is_truncated_at_a_word_boundary_and_parses() {
    let words = (0..60).map(|index| format!("word{index}")).collect::<Vec<_>>().join(" ");
    let activity = subagent_pending_question_activity(Some(&format!("Should I {words}?")));
    assert!(utf16_len(&activity) <= MAX_SUBAGENT_ACTIVITY_CHARS);
    assert!(activity.starts_with("Should I word0 word1"));
    let re = regex::Regex::new(r"word\d+\.\.\.$").unwrap();
    assert!(re.is_match(&activity));
    let body = &activity[..activity.len() - 3];
    let kept_words: Vec<&str> = body.split(' ').collect();
    assert!(words.split(' ').any(|w| w == *kept_words.last().unwrap()));
    assert!(parse_subagent_run_snapshot_v2(&merge(v2("needs_attention"), json!({ "activity": activity }))).is_some());

    let emoji = subagent_pending_question_activity(Some(&"😀".repeat(200)));
    assert!(utf16_len(&emoji) <= MAX_SUBAGENT_ACTIVITY_CHARS);
    assert!(emoji.ends_with("..."));
    let kept = &emoji[..emoji.len() - 3];
    assert!(utf16_len(kept) > 0);
    assert_eq!(kept, "😀".repeat(utf16_len(kept) / 2));
}

/// ts: pending question activity redacts secrets before it reaches a snapshot
#[test]
fn pending_question_activity_redacts_secrets_before_it_reaches_a_snapshot() {
    let activity = subagent_pending_question_activity(Some(
        "Can I use sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCD for the deploy?",
    ));
    assert!(!activity.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(regex::Regex::new(r"^Can I use .+ for the deploy\?$").unwrap().is_match(&activity));
    assert!(parse_subagent_run_snapshot_v2(&merge(v2("needs_attention"), json!({ "activity": activity }))).is_some());
}

/// ts: history detail accepts only bounded sanitized effect activity envelopes
#[test]
fn history_detail_accepts_only_bounded_sanitized_effect_activity_envelopes() {
    let effect = json!({
        "version": 1,
        "kind": "mcp_mutation",
        "state": "unknown",
        "label": "Remote change outcome unknown. Check the remote system before retrying.",
        "updatedAt": 2_100,
    });
    let detail = json!({ "version": 1, "snapshot": v2("completed"), "effects": [effect.clone()] });
    assert_eq!(to_value(&parse_subagent_history_detail_v1(&detail).unwrap()), detail);
    assert!(
        parse_subagent_history_detail_v1(&merge(
            detail.clone(),
            json!({ "effects": [merge(effect.clone(), json!({ "terminalDigest": "a".repeat(64) }))] })
        ))
        .is_none()
    );
    assert!(parse_subagent_history_detail_v1(&merge(detail.clone(), json!({ "rawResult": "secret" }))).is_none());
    let many: Vec<Value> = (0..513).map(|_| effect.clone()).collect();
    assert!(parse_subagent_history_detail_v1(&merge(detail, json!({ "effects": many }))).is_none());
}

/// ts: pending questions redact control-split credentials before flattening
#[test]
fn pending_questions_redact_control_split_credentials_before_flattening() {
    for control in ["\u{000b}", "\u{0000}", "\u{001b}"] {
        let activity = subagent_pending_question_activity(Some(&format!(
            "Use s{control}k-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCD?"
        )));
        assert!(!activity.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(
            parse_subagent_run_snapshot_v2(&merge(v2("needs_attention"), json!({ "activity": activity }))).is_some()
        );
    }
}

/// ts: subagentRunStateProgresses enforces the exhaustive transition matrix for allowStopped true and false
#[test]
fn subagent_run_state_progresses_enforces_the_exhaustive_transition_matrix_for_allow_stopped_true_and_false() {
    let all = [
        "queued",
        "starting",
        "running",
        "needs_attention",
        "completed",
        "failed",
        "timed_out",
        "interrupted",
        "stopped",
        "unknown",
    ];
    let expected = |current: &str| -> Vec<&str> {
        match current {
            "queued" => all.to_vec(),
            "starting" => all[1..].to_vec(),
            "running" | "needs_attention" => all[2..].to_vec(),
            _ => vec![],
        }
    };
    for current in all {
        let allowed = expected(current);
        assert_eq!(
            is_subagent_run_state_terminal(current),
            allowed.is_empty(),
            "terminal classification for {current}"
        );
        for next in all {
            let with_stopped = allowed.contains(&next);
            assert_eq!(
                subagent_run_state_progresses(current, next, None),
                with_stopped,
                "default progression {current} -> {next}"
            );
            assert_eq!(
                subagent_run_state_progresses(current, next, Some(true)),
                with_stopped,
                "allowStopped:true progression {current} -> {next}"
            );
            assert_eq!(
                subagent_run_state_progresses(current, next, Some(false)),
                with_stopped && next != "stopped",
                "allowStopped:false progression {current} -> {next}"
            );
        }
    }
    assert!(!subagent_run_state_progresses("bogus", "running", None));
    assert!(!subagent_run_state_progresses("queued", "bogus", None));
}

fn progressed(state: &str, extra: Value) -> Value {
    merge(v2(state), extra)
}

/// ts: subagentRunSnapshotUpdateIsMonotonic enforces state, identity, and exact-replay rules
#[test]
fn subagent_run_snapshot_update_is_monotonic_enforces_state_identity_and_exact_replay_rules() {
    let queued = v2("queued");
    let counters = json!({ "turns": 3, "tools": 4, "tokens": 150, "milestones": ["reading"] });
    let running = progressed("running", merge(json!({ "revision": 2, "updatedAt": 2_500 }), counters.clone()));
    let attention =
        progressed("needs_attention", merge(json!({ "revision": 3, "updatedAt": 2_600 }), counters.clone()));
    let stopped =
        progressed("stopped", merge(json!({ "revision": 4, "updatedAt": 2_700, "finishedAt": 2_700 }), counters));

    assert!(subagent_run_snapshot_update_is_monotonic(&queued, &running, false));
    assert!(subagent_run_snapshot_update_is_monotonic(&running, &attention, false));
    assert!(subagent_run_snapshot_update_is_monotonic(
        &attention,
        &merge(running.clone(), json!({ "revision": 4, "updatedAt": 2_650 })),
        false
    ));
    assert!(subagent_run_snapshot_update_is_monotonic(&attention, &stopped, false));
    assert!(!subagent_run_snapshot_update_is_monotonic(
        &stopped,
        &merge(running.clone(), json!({ "revision": 5, "updatedAt": 2_800 })),
        false
    ));
    assert!(!subagent_run_snapshot_update_is_monotonic(
        &running,
        &merge(queued.clone(), json!({ "revision": 3, "updatedAt": 2_600 })),
        false
    ));
    assert!(!subagent_run_snapshot_update_is_monotonic(&running, &running, false));
    assert!(subagent_run_snapshot_update_is_monotonic(&running, &running, true));
    assert!(!subagent_run_snapshot_update_is_monotonic(&queued, &merge(running, json!({ "label": "Renamed" })), false));
}

/// ts: parsedSubagentRunSnapshotUpdateIsMonotonic matches raw monotonicity rules without re-parsing
#[test]
fn parsed_subagent_run_snapshot_update_is_monotonic_matches_raw_monotonicity_rules_without_re_parsing() {
    let queued_raw = merge(v2("queued"), json!({ "projectionNotices": ["task_truncated"] }));
    let running_raw = progressed(
        "running",
        json!({ "revision": 2, "updatedAt": 2_500, "turns": 3, "tools": 4, "tokens": 150, "milestones": ["reading"], "projectionNotices": ["task_truncated"] }),
    );
    let completed_raw = progressed(
        "completed",
        json!({
            "revision": 3, "updatedAt": 2_900, "finishedAt": 2_900, "turns": 4, "tools": 5, "tokens": 220,
            "milestones": ["reading", "composing"], "projectionNotices": ["task_truncated", "report_truncated"],
            "warnings": ["Minor warning"]
        }),
    );
    let queued = parsed_v2(queued_raw.clone());
    let running = parsed_v2(running_raw.clone());
    let completed = parsed_v2(completed_raw.clone());

    let pairs: Vec<(Value, Value, bool, bool)> = vec![
        (queued_raw.clone(), running_raw.clone(), false, true),
        (running_raw.clone(), completed_raw.clone(), false, true),
        (v2("queued"), running_raw.clone(), false, false),
        (completed_raw.clone(), merge(running_raw.clone(), json!({ "revision": 4, "updatedAt": 3_000 })), false, false),
        (running_raw.clone(), running_raw.clone(), false, false),
        (running_raw.clone(), running_raw.clone(), true, true),
        (completed_raw.clone(), completed_raw.clone(), true, true),
        (
            completed_raw.clone(),
            merge(completed_raw.clone(), json!({ "warnings": ["Rewritten on same revision"] })),
            true,
            false,
        ),
        (
            running_raw.clone(),
            merge(running_raw.clone(), json!({ "revision": 3, "milestones": ["composing"] })),
            false,
            false,
        ),
        (
            running_raw.clone(),
            merge(running_raw.clone(), json!({ "revision": 3, "authorityRevision": 2 })),
            false,
            false,
        ),
    ];
    let _ = (&queued, &running, &completed);
    for (current, next, replay, expected) in pairs {
        let (pc, pn) = (parsed_v2(current.clone()), parsed_v2(next.clone()));
        assert_eq!(parsed_subagent_run_snapshot_update_is_monotonic(&pc, &pn, replay), expected, "{current} -> {next}");
        assert_eq!(subagent_run_snapshot_update_is_monotonic(&current, &next, replay), expected);
    }
}

/// ts: adaptSubagentRunSnapshotV2ToV1 validates once and returns fresh array clones
#[test]
fn adapt_subagent_run_snapshot_v2_to_v1_validates_once_and_returns_fresh_array_clones() {
    let source = parse_subagent_run_snapshot_v2(&merge(
        v2("stopped"),
        json!({ "milestones": ["reading"], "projectionNotices": ["display_filtered"], "warnings": ["Stopped cleanly"] }),
    ))
    .unwrap();
    // TS counts getter reads of `taskPreview`; a Rust struct field has no getter, so the
    // validate-once rule is the single parse inside the adapter. Fresh clones: owned Vecs.
    let adapted = adapt_subagent_run_snapshot_v2_to_v1(&source).unwrap();
    assert_eq!(adapted.version, 1);
    assert_eq!(to_value(&adapted.state), json!("interrupted"));
    assert_ne!(adapted.warnings.as_ptr(), source.warnings.as_ptr());
    assert_ne!(adapted.milestones.as_ref().unwrap().as_ptr(), source.milestones.as_ref().unwrap().as_ptr());
    assert_ne!(
        adapted.projection_notices.as_ref().unwrap().as_ptr(),
        source.projection_notices.as_ref().unwrap().as_ptr()
    );
}

/// A model's id is text (`safeText(value.modelId, 160)`, renderer/shared/subagent-runs.ts:441), not one
/// of Aiden's own ids: every OpenRouter model has a slash in its own.
#[test]
fn a_helper_on_an_openrouter_model_has_a_valid_record() {
    for state in ["running", "completed"] {
        for id in ["google/gemini-2.5-flash", "deepseek/deepseek-chat-v3.1:free", "@cf/meta/llama-3.1-8b-instruct"] {
            let record = merge(v2(state), json!({ "modelId": id }));
            assert!(parse_subagent_run_snapshot_v2(&record).is_some(), "{state} {id}");
        }
    }
    for id in ["", " ", "two\nlines", "model api_key=abcdefghijklmnop"] {
        assert!(parse_subagent_run_snapshot_v2(&merge(v2("running"), json!({ "modelId": id }))).is_none(), "{id:?}");
    }
}
