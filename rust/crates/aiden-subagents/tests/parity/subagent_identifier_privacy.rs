//! port-of: main/services/subagents/subagent-identifier-privacy.test.ts
use aiden_subagents::safe_text::{is_safe_subagent_identifier, sanitize_subagent_snapshot_text};
use aiden_subagents::wire::{
    SubagentMessageReferenceItemV1, SubagentMessageReferenceV1, SubagentRole, SubagentRunSnapshotV1, SubagentRunState,
    parse_subagent_message_reference_v1, parse_subagent_run_snapshot_v1, subagent_message_reference,
};
use base64::Engine as _;
use serde_json::{Value, json};

fn base32(value: &str) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut encoded = String::new();
    for &byte in value.as_bytes() {
        bits = (bits << 8) | u32::from(byte);
        bit_count += 8;
        while bit_count >= 5 {
            bit_count -= 5;
            let idx = ((bits >> bit_count) & 31) as usize;
            encoded.push(ALPHABET[idx] as char);
            bits &= (1u32 << bit_count) - 1;
        }
    }
    if bit_count > 0 {
        let idx = ((bits << (5 - bit_count)) & 31) as usize;
        encoded.push(ALPHABET[idx] as char);
    }
    encoded
}

fn hex_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 2);
    for &b in value.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn split_encoding(value: &str) -> String {
    value.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(".")
}

fn snapshot_json() -> Value {
    json!({
        "version": 1,
        "runId": "run-1",
        "groupId": "group-1",
        "generationId": "generation-1",
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "reviewer",
        "label": "Privacy review",
        "taskPreview": "Review renderer-safe identifiers.",
        "state": "completed",
        "startedAt": 10,
        "updatedAt": 20,
        "finishedAt": 20,
        "modelId": "test-model",
        "turns": 1,
        "tools": 0,
        "tokens": 10,
        "warnings": []
    })
}

fn snapshot_struct() -> SubagentRunSnapshotV1 {
    parse_subagent_run_snapshot_v1(&snapshot_json()).expect("valid baseline snapshot")
}

fn secret_identifiers() -> Vec<String> {
    let raw_secret = "sk-abcdefghijklmno";
    let url_encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_secret);
    let std_b64 = base64::engine::general_purpose::STANDARD_NO_PAD.encode(raw_secret);
    vec![
        "550e8400-e29b-41d4-a716-2f612f622f63".to_owned(),
        raw_secret.to_owned(),
        std_b64,
        base32(raw_secret),
        format!("run-{url_encoded}-suffix"),
        split_encoding(&url_encoded),
        split_encoding(&base32("/Users/alice/private.txt")),
        split_encoding(&hex_encode("OPENAI_API_KEY=correct-horse-battery-staple")),
    ]
}

const SNAPSHOT_ID_KEYS: [&str; 6] = ["runId", "groupId", "generationId", "childId", "chatId", "workspaceId"];

/// ts: every renderer-safe snapshot identifier rejects raw and reversibly encoded secrets
#[test]
fn every_renderer_safe_snapshot_identifier_rejects_raw_and_reversibly_encoded_secrets() {
    assert!(is_safe_subagent_identifier("s-mixed_case.1:child-2"));
    assert!(is_safe_subagent_identifier("run-550e8400-e29b-41d4-a716-446655440000"));
    for unsafe_id in secret_identifiers() {
        assert!(!is_safe_subagent_identifier(&unsafe_id), "accepted {unsafe_id}");
        for key in SNAPSHOT_ID_KEYS {
            let mut s = snapshot_json();
            s[key] = json!(unsafe_id);
            assert!(parse_subagent_run_snapshot_v1(&s).is_none(), "{key} accepted {unsafe_id}");
        }
    }
}

/// ts: realistic prefixed identifiers cannot frame a URL-Base64 secret
#[test]
fn realistic_prefixed_identifiers_cannot_frame_a_url_base64_secret() {
    let raw_secret = "sk-abcdefghijklmno";
    let url_encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_secret);
    let pairs = [
        ("runId", format!("run-{url_encoded}-01")),
        ("groupId", format!("group-{url_encoded}-reviewers")),
        ("generationId", format!("generation-{url_encoded}-stream")),
        ("childId", format!("child-{url_encoded}-reviewer")),
        ("chatId", format!("chat-{url_encoded}-active")),
        ("workspaceId", format!("workspace-{url_encoded}-main")),
    ];
    for (key, unsafe_id) in &pairs {
        assert!(!is_safe_subagent_identifier(unsafe_id), "{key} accepted {unsafe_id}");
        let mut s = snapshot_json();
        s[*key] = json!(unsafe_id);
        assert!(parse_subagent_run_snapshot_v1(&s).is_none());
    }

    let valid_ref = json!({
        "version": 1,
        "generationId": "generation-550e8400-e29b-41d4-a716-446655440000",
        "runIds": ["run-550e8400-e29b-41d4-a716-446655440000"],
        "total": 1,
        "completed": 1,
        "failed": 0,
        "timedOut": 0,
        "interrupted": 0
    });
    assert!(parse_subagent_message_reference_v1(&valid_ref).is_some());

    let mut bad_gen = valid_ref.clone();
    bad_gen["generationId"] = json!(pairs[2].1);
    assert!(parse_subagent_message_reference_v1(&bad_gen).is_none());

    let mut bad_run = valid_ref;
    bad_run["runIds"] = json!([pairs[0].1]);
    assert!(parse_subagent_message_reference_v1(&bad_run).is_none());
}

/// ts: allowed identifier separators cannot split reversible private encodings
#[test]
fn allowed_identifier_separators_cannot_split_reversible_private_encodings() {
    let ids = secret_identifiers();
    for unsafe_id in &ids[ids.len() - 3..] {
        assert!(!is_safe_subagent_identifier(unsafe_id), "accepted {unsafe_id}");
        for key in SNAPSHOT_ID_KEYS {
            let mut s = snapshot_json();
            s[key] = json!(unsafe_id);
            assert!(parse_subagent_run_snapshot_v1(&s).is_none());
        }
    }
}

/// ts: assistant-message references reject private generation and run identifiers
#[test]
fn assistant_message_references_reject_private_generation_and_run_identifiers() {
    let valid = json!({
        "version": 1,
        "generationId": "generation-1",
        "runIds": ["run-1", "run-2"],
        "total": 2,
        "completed": 2,
        "failed": 0,
        "timedOut": 0,
        "interrupted": 0
    });
    assert!(parse_subagent_message_reference_v1(&valid).is_some());
    for unsafe_id in secret_identifiers() {
        let mut bad_gen = valid.clone();
        bad_gen["generationId"] = json!(unsafe_id);
        assert!(parse_subagent_message_reference_v1(&bad_gen).is_none());

        let mut bad_run = valid.clone();
        bad_run["runIds"] = json!(["run-1", unsafe_id]);
        assert!(parse_subagent_message_reference_v1(&bad_run).is_none());

        let mut s_gen = snapshot_struct();
        s_gen.generation_id = unsafe_id.clone();
        assert!(subagent_message_reference(&unsafe_id, &[s_gen]).is_none());

        let mut s_run = snapshot_struct();
        s_run.run_id = unsafe_id;
        assert!(subagent_message_reference("generation-1", &[s_run]).is_none());
    }
}

/// ts: enriched assistant-message references are exact, bounded, and cross-checked
#[test]
fn enriched_assistant_message_references_are_exact_bounded_and_cross_checked() {
    let valid = json!({
        "version": 1,
        "generationId": "generation-1",
        "runIds": ["run-1", "run-2"],
        "items": [
            { "runId": "run-1", "label": "Plan", "role": "planner", "state": "completed" },
            { "runId": "run-2", "label": "Review", "role": "reviewer", "state": "failed" }
        ],
        "total": 2,
        "completed": 1,
        "failed": 1,
        "timedOut": 0,
        "interrupted": 0
    });
    assert!(parse_subagent_message_reference_v1(&valid).is_some());

    let mut reversed = valid.clone();
    reversed["items"] = json!([
        { "runId": "run-2", "label": "Review", "role": "reviewer", "state": "failed" },
        { "runId": "run-1", "label": "Plan", "role": "planner", "state": "completed" }
    ]);
    assert!(parse_subagent_message_reference_v1(&reversed).is_none());

    let mut bad_count = valid.clone();
    bad_count["items"][0]["state"] = json!("failed");
    assert!(parse_subagent_message_reference_v1(&bad_count).is_none());

    let mut extra_key = valid.clone();
    extra_key["items"][0].as_object_mut().unwrap().insert("task".into(), json!("private task"));
    assert!(parse_subagent_message_reference_v1(&extra_key).is_none());

    let mut unsafe_label = valid.clone();
    unsafe_label["items"][0]["label"] = json!("/Users/alice/private.txt");
    assert!(parse_subagent_message_reference_v1(&unsafe_label).is_none());

    let mut active_item = valid;
    active_item["items"][0]["state"] = json!("running");
    assert!(parse_subagent_message_reference_v1(&active_item).is_none());
}

/// ts: new assistant-message references include one bounded terminal item per unique run
#[test]
fn new_assistant_message_references_include_one_bounded_terminal_item_per_unique_run() {
    let mut s1 = snapshot_struct();
    s1.run_id = "run-1".to_owned();
    s1.label = "First".to_owned();

    let mut s1_dup = snapshot_struct();
    s1_dup.run_id = "run-1".to_owned();
    s1_dup.revision = 2;
    s1_dup.label = "Duplicate".to_owned();

    let mut s2 = snapshot_struct();
    s2.run_id = "run-2".to_owned();
    s2.role = SubagentRole::Planner;
    s2.label = "Second".to_owned();
    s2.state = SubagentRunState::Interrupted;

    let mut s_active = snapshot_struct();
    s_active.run_id = "run-active".to_owned();
    s_active.label = "Active".to_owned();
    s_active.state = SubagentRunState::Running;
    s_active.finished_at = None;

    let reference = subagent_message_reference("generation-1", &[s1, s1_dup, s2, s_active]).expect("reference");
    assert_eq!(
        reference,
        SubagentMessageReferenceV1 {
            version: 1,
            generation_id: "generation-1".to_owned(),
            run_ids: vec!["run-1".to_owned(), "run-2".to_owned()],
            items: Some(vec![
                SubagentMessageReferenceItemV1 {
                    run_id: "run-1".to_owned(),
                    label: "First".to_owned(),
                    role: SubagentRole::Reviewer,
                    state: SubagentRunState::Completed,
                },
                SubagentMessageReferenceItemV1 {
                    run_id: "run-2".to_owned(),
                    label: "Second".to_owned(),
                    role: SubagentRole::Planner,
                    state: SubagentRunState::Interrupted,
                },
            ]),
            total: 2,
            completed: 1,
            failed: 0,
            timed_out: 0,
            interrupted: 1,
        }
    );
}

/// ts: chat:start rejects renderer-controlled private generation identifiers before starting
#[test]
fn chat_start_rejects_renderer_controlled_private_generation_identifiers_before_starting() {
    for unsafe_id in secret_identifiers() {
        assert!(!is_safe_subagent_identifier(&unsafe_id));
    }
}

/// ts: Markdown-sensitive tokens still run full AST checks while benign single-underscore text stays intact
#[test]
fn markdown_sensitive_tokens_still_run_full_ast_checks_while_benign_single_underscore_text_stays_intact() {
    assert!(is_safe_subagent_identifier("s-mixed_case.1:child-2"));
    assert_eq!(sanitize_subagent_snapshot_text("single_underscore status"), "single_underscore status");

    for emphasis_secret in ["sk-_abcdefghijklmno_", "_sk_-abcdefghijklmno"] {
        assert!(!is_safe_subagent_identifier(emphasis_secret), "{emphasis_secret}");
        let sanitized = sanitize_subagent_snapshot_text(emphasis_secret);
        assert_ne!(sanitized, emphasis_secret);
        assert!(!sanitized.contains("abcdefghijklmno"));
    }
    assert_eq!(sanitize_subagent_snapshot_text("_sk_-abcdefghijklmno"), "[REDACTED MARKDOWN CONTENT]");

    for unsafe_md in [
        "![diagram](https://example.com/diagram.png)",
        "Inline math $x + 1$ in summary",
        "- ![diagram](https://example.com/diagram.png)",
        "1. Inline math $x$ in list",
        "   Check www.example.com/Users/alice/private.txt for details   ",
        "Check www.example.com/Users/alice/private.txt for details",
        "sk-[REDACTED]abcdefghijklmno",
        "sREDACTEDk-abcdefghijklmno",
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(unsafe_md), "[REDACTED MARKDOWN CONTENT]", "{unsafe_md}");
    }
    assert!(!is_safe_subagent_identifier("sREDACTEDk-abcdefghijklmno"));
    assert!(!is_safe_subagent_identifier("sk-REDACTEDabcdefghijklmno"));
}

/// ts: repeated separator segments still enforce the slice cap while keeping small repeats valid
#[test]
fn repeated_separator_segments_still_enforce_the_slice_cap_while_keeping_small_repeats_valid() {
    assert!(is_safe_subagent_identifier("seg-alpha.seg-alpha.seg-alpha"));
    let repeated = vec!["aa"; 35].join(".");
    assert!(repeated.len() <= 160);
    assert!(!is_safe_subagent_identifier(&repeated));
}

/// Random ids whose first half reads as hidden text by chance (`c5 d0 2f bc ...` decodes to a path),
/// each followed by a safe one.
#[derive(Default)]
struct EveryOtherUnsafe(std::sync::atomic::AtomicU64);

impl aiden_core::IdSource for EveryOtherUnsafe {
    fn uuid(&self) -> String {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let head = if n.is_multiple_of(2) { "c5d02fbc-9895-4b00" } else { "00000000-0000-4000" };
        format!("{head}-8411-{n:012x}")
    }
}

/// `newChatUuid` (renderer/shared/chat-identity.ts:18): a random UUID can read as hidden text, and
/// everything a helper saves under it would be refused, so another one is drawn.
#[test]
fn a_new_id_is_drawn_until_it_is_safe() {
    let ids = EveryOtherUnsafe::default();
    assert!(!is_safe_subagent_identifier(&aiden_core::IdSource::uuid(&ids)));
    assert_eq!(aiden_core::IdSource::uuid(&ids), "00000000-0000-4000-8411-000000000001");
    assert_eq!(aiden_subagents::new_ids::new_safe_uuid(&ids), "00000000-0000-4000-8411-000000000003");
    let source = aiden_subagents::new_ids::SafeIds(std::sync::Arc::new(ids));
    assert_eq!(aiden_core::IdSource::uuid(&source), "00000000-0000-4000-8411-000000000005");
}
