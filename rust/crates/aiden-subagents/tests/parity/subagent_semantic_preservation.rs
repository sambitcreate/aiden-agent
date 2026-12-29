//! port-of: main/services/subagents/subagent-semantic-preservation.test.ts

use std::sync::Arc;

use aiden_shared::redaction::{clear_secret_group, register_secret_values};
use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, parse_subagent_tool_request};
use aiden_subagents::event_projector::{
    RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::forked_context::redact_private_fork_text;
use aiden_subagents::safe_text::{
    sanitize_subagent_snapshot_text, sanitize_subagent_snapshot_text_with_facts, sanitize_subagent_text,
    sanitize_subagent_work_text,
};
use aiden_subagents::wire::{SubagentRole, parse_subagent_run_snapshot_v1};
use base64::Engine as _;
use serde_json::json;

const SAFE_TASK_AND_MODEL_TEXT: &[&str] = &[
    "and report back",
    "Investigate the provider boundary and report back",
    "Discuss token, session, and secret handling as ordinary prose.",
    "const token = process.env.OPENAI_API_KEY;",
    "const sessionId = currentSession.id;",
    "123e4567-e89b-12d3-a456-426614174000",
    "SGVsbG8gd29ybGQ=",
    "deadbeefcafebabe",
    "GET /api/v1/session HTTP/1.1",
    "Route /users/123e4567-e89b-12d3-a456-426614174000",
    "こんにちは世界 — café — مرحبا",
    "Unknown &notARealEntity; remains literal text.",
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGV4YW1wbGVwdWJsaWNrZXltYXRlcmlhbA== alice@example.com",
];

const IMPLEMENTER_TASK_WITH_LABEL_BLOCKS: &str = concat!(
    "Add cooking times to cookbook.html.\n",
    "\n",
    "JSON:\n",
    "  {\"recipes\": [{\"name\": \"Dal\", \"minutes\": 40}]}\n",
    "TASK:\n",
    "  Keep the layout; add a time badge.\n",
    "Report the files you changed."
);

const FAKE_PHRASE: &str = "fake abandon ability able about above absent absorb abstract absurd abuse access";

fn make_projector(tag: &str) -> SubagentEventProjector {
    SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: format!("generation-{tag}"),
        chat_id: format!("chat-{tag}"),
        workspace_id: format!("workspace-{tag}"),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })
}

fn begin_task(
    projector: &SubagentEventProjector,
    tag: &str,
    role: SubagentRole,
    label: &str,
    task: &str,
    model_id: &str,
) -> aiden_subagents::wire::SubagentRunSnapshotV1 {
    projector
        .register(RegisterSubagentRunInput {
            run_id: format!("run-{tag}"),
            group_id: format!("group-{tag}"),
            generation_id: format!("generation-{tag}"),
            child_id: format!("child-{tag}"),
            chat_id: format!("chat-{tag}"),
            workspace_id: format!("workspace-{tag}"),
            role,
            label: label.to_owned(),
            task: task.to_owned(),
            model_id: model_id.to_owned(),
            model_selection_source: None,
            context_window: None,
        })
        .expect("register")
}

/// ts: model-facing text preserves ${JSON.stringify(value)}
#[test]
fn model_facing_text_preserves_safe_values() {
    for &value in SAFE_TASK_AND_MODEL_TEXT {
        assert_eq!(sanitize_subagent_text(value), value, "{value}");
    }
}

/// ts: snapshot text preserves ${JSON.stringify(value)}
#[test]
fn snapshot_text_preserves_safe_values() {
    for &value in SAFE_TASK_AND_MODEL_TEXT {
        assert_eq!(sanitize_subagent_snapshot_text(value), value, "{value}");
    }
}

/// ts: subagent request parsing preserves the authored task exactly
#[test]
fn subagent_request_parsing_preserves_the_authored_task_exactly() {
    let task = SAFE_TASK_AND_MODEL_TEXT.join("\n");
    let parsed = parse_subagent_tool_request(
        &json!({ "tasks": [{ "role": "scout", "label": "Semantic review", "task": task }] }),
        &ParseSubagentToolRequestOptions::default(),
    )
    .expect("valid request");
    assert_eq!(parsed.tasks[0].task, task);
}

/// ts: projected task previews and model identifiers preserve safe input exactly
#[test]
fn projected_task_previews_and_model_identifiers_preserve_safe_input_exactly() {
    let task = "Investigate the provider boundary and report back";
    let model_id = "openrouter/deepseek/deepseek-v3.2-session-123e4567-e89b-12d3-a456-426614174000";
    let projector = make_projector("semantic-preservation");
    let snap = begin_task(&projector, "semantic-preservation", SubagentRole::Scout, "Semantic review", task, model_id);
    assert_eq!(snap.task_preview, task);
    assert_eq!(snap.model_id, model_id);
    let val = serde_json::to_value(&snap).expect("json");
    assert_eq!(parse_subagent_run_snapshot_v1(&val), Some(snap));
}

/// ts: snapshot sanitizer reports replacements without inferring from literal markers
#[test]
fn snapshot_sanitizer_reports_replacements_without_inferring_from_literal_markers() {
    let literal = "Document [REDACTED] and [REDACTED ENCODED TEXT] literally.";
    let res = sanitize_subagent_snapshot_text_with_facts(literal);
    assert_eq!(res.text, literal);
    assert!(!res.redacted);

    let cred = sanitize_subagent_snapshot_text_with_facts("Document [REDACTED] then token=actual-secret-value");
    assert_eq!(cred.text, "Document [REDACTED] then token=[REDACTED]");
    assert!(cred.redacted);

    let encoded = base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=actual-secret-value");
    let enc_res = sanitize_subagent_snapshot_text_with_facts(&format!("Literal [REDACTED ENCODED TEXT] {encoded}"));
    assert_eq!(enc_res.text, "[REDACTED ENCODED TEXT]");
    assert!(enc_res.redacted);
}

/// ts: actual credentials and private keys stay redacted at model and snapshot exposure boundaries
#[test]
fn actual_credentials_and_private_keys_stay_redacted_at_model_and_snapshot_exposure_boundaries() {
    let private_key = [
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "b3BlbnNzaC1rZXktdjEAAAAAactualPrivateMaterial",
        "-----END OPENSSH PRIVATE KEY-----",
    ]
    .join("\n");
    let ghp = format!("GitHub token ghp_{}", "a".repeat(32));
    for value in [
        "api_key=actual-secret-value",
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.actual.signature",
        ghp.as_str(),
        private_key.as_str(),
    ] {
        for safe in [sanitize_subagent_text(value), sanitize_subagent_snapshot_text(value)] {
            assert_ne!(safe, value);
            assert!(safe.contains("REDACTED"), "expected REDACTED in: {safe}");
            assert!(!safe.contains("actual-secret-value"));
            assert!(!safe.contains("actual.signature"));
            assert!(!safe.contains("ghp_aaaaaaaa"));
            assert!(!safe.contains("actualPrivateMaterial"));
        }
    }
}

/// ts: terminal controls cannot survive either exposure boundary
#[test]
fn terminal_controls_cannot_survive_either_exposure_boundary() {
    let unsafe_values = [
        "ordinary\x1b[2Jtext",
        "link\x1b]8;;https://evil.example\x07click\x1b]8;;\x07",
        "api\0_key=actual-secret-value",
        "direction\u{202E}override",
    ];
    for value in unsafe_values {
        for safe in [sanitize_subagent_text(value), sanitize_subagent_snapshot_text(value)] {
            assert!(
                !safe.chars().any(|c| {
                    let cp = c as u32;
                    cp <= 0x1f || (0x7f..=0x9f).contains(&cp) || cp == 0x202e
                }),
                "control survived: {safe:?}"
            );
            assert!(!safe.contains("actual-secret-value"));
        }
    }
}

/// ts: a task with JSON: and TASK: label blocks shows in full in the saved panel view
#[test]
fn a_task_with_json_and_task_label_blocks_shows_in_full_in_the_saved_panel_view() {
    let projector = make_projector("label-blocks");
    let snap = begin_task(
        &projector,
        "label-blocks",
        SubagentRole::Implementer,
        "Cooking times",
        IMPLEMENTER_TASK_WITH_LABEL_BLOCKS,
        "test-model",
    );
    assert_eq!(
        snap.task_preview,
        "Add cooking times to cookbook.html. JSON — {\"recipes\": [{\"name\": \"Dal\", \"minutes\": 40}]} TASK — Keep the layout; add a time badge. Report the files you changed."
    );
    assert_eq!(snap.projection_notices, None);
    let val = serde_json::to_value(&snap).unwrap();
    assert_eq!(parse_subagent_run_snapshot_v1(&val), Some(snap));
    assert_eq!(sanitize_subagent_text(IMPLEMENTER_TASK_WITH_LABEL_BLOCKS), IMPLEMENTER_TASK_WITH_LABEL_BLOCKS);
}

/// ts: a real API_KEY: block stays hidden while the text around it survives
#[test]
fn a_real_api_key_block_stays_hidden_while_the_text_around_it_survives() {
    let value = "Use this config:\nAPI_KEY:\n  abcd1234efgh5678\nDone.";
    for safe in [sanitize_subagent_text(value), sanitize_subagent_snapshot_text(value)] {
        assert!(!safe.contains("abcd1234efgh5678"), "leaked: {safe}");
        assert!(safe.starts_with("Use this config:\n"), "{safe}");
        assert!(safe.ends_with("\nDone."), "{safe}");
    }
}

/// ts: a ${block.name}: block is hidden by the parent, snapshot and panel filters
#[test]
fn a_secret_named_block_is_hidden_by_the_parent_snapshot_and_panel_filters() {
    let blocks: Vec<(&str, String, Vec<&str>)> = vec![
        ("PASSPHRASE", "Setup:\nPASSPHRASE:\n  correct-horse-battery\nDone.".to_owned(), vec!["correct-horse-battery"]),
        ("KEY", "Setup:\nKEY:\n  zq81LmPq0xWv\nDone.".to_owned(), vec!["zq81LmPq0xWv"]),
        ("APITOKEN", "Setup:\nAPITOKEN:\n  tok9vXaa71Rr\nDone.".to_owned(), vec!["tok9vXaa71Rr"]),
        ("API_KEY", "Setup:\nAPI_KEY:\n  mz71Qa0bWx4Kp\nDone.".to_owned(), vec!["mz71Qa0bWx4Kp"]),
        ("apiToken", "Setup:\napiToken:\n  rt5Nv8Xq2Lw9\nDone.".to_owned(), vec!["rt5Nv8Xq2Lw9"]),
        (
            "multi-line Password",
            "Setup:\nPassword:\n  hunter2-plain\n  hunter3-second\nDone.".to_owned(),
            vec!["hunter2-plain", "hunter3-second"],
        ),
        (
            "multi-line apikey",
            "Setup:\napikey:\n  ak7Qw2Zx9Lm4\n  ak8Rt3Yv0Np5\nDone.".to_owned(),
            vec!["ak7Qw2Zx9Lm4", "ak8Rt3Yv0Np5"],
        ),
        (
            "multi-line authtoken",
            "Setup:\nauthtoken:\n  at4Hd8Ks1Pq6\n  at5Je9Lt2Qr7\nDone.".to_owned(),
            vec!["at4Hd8Ks1Pq6", "at5Je9Lt2Qr7"],
        ),
        (
            "multi-line accesstoken",
            "Setup:\naccesstoken:\n  ac3Fg7Jm0Ow2\n  ac4Gh8Kn1Px3\nDone.".to_owned(),
            vec!["ac3Fg7Jm0Ow2", "ac4Gh8Kn1Px3"],
        ),
        (
            "multi-line Credentials",
            "Setup:\nCredentials:\n  cr6Tb0Wd4Ys8\n  cr7Uc1Xe5Zt9\nDone.".to_owned(),
            vec!["cr6Tb0Wd4Ys8", "cr7Uc1Xe5Zt9"],
        ),
        (
            "multi-line creds",
            "Setup:\ncreds:\n  cs2Mn6Pr0Tv4\n  cs3No7Qs1Uw5\nDone.".to_owned(),
            vec!["cs2Mn6Pr0Tv4", "cs3No7Qs1Uw5"],
        ),
        (
            "multi-line Creds",
            "Setup:\nCreds:\n  cd9Vb3Xd7Zf1\n  cd0Wc4Ye8Ag2\nDone.".to_owned(),
            vec!["cd9Vb3Xd7Zf1", "cd0Wc4Ye8Ag2"],
        ),
        (
            "multi-line Secrets",
            "Setup:\nSecrets:\n  se5Kl9Np3Rt7\n  se6Lm0Oq4Su8\nDone.".to_owned(),
            vec!["se5Kl9Np3Rt7", "se6Lm0Oq4Su8"],
        ),
        (
            "multi-line PASSWORD",
            "Setup:\nPASSWORD:\n  firstline-hunter2\n  secondline-hunter3\nDone.".to_owned(),
            vec!["firstline-hunter2", "secondline-hunter3"],
        ),
    ];
    for (name, text, secrets) in blocks {
        let projector = make_projector("secret-block");
        let snap = begin_task(&projector, "secret-block", SubagentRole::Scout, "Secret block", &text, "test-model");
        for safe in [sanitize_subagent_text(&text), sanitize_subagent_snapshot_text(&text)] {
            for secret in &secrets {
                assert!(!safe.contains(secret), "{name}: {secret} leaked: {safe}");
            }
            assert!(safe.starts_with("Setup:\n"), "{name}: {safe}");
            assert!(safe.ends_with("\nDone."), "{name}: {safe}");
        }
        for secret in &secrets {
            assert!(!snap.task_preview.contains(secret), "{name}: {secret} leaked in preview: {}", snap.task_preview);
        }
        assert!(snap.task_preview.starts_with("Setup: "), "{name}: {}", snap.task_preview);
    }
}

/// ts: prose heading blocks without a secret-like name survive the parent, panel and preview filters
#[test]
fn prose_heading_blocks_without_a_secret_like_name_survive_the_parent_panel_and_preview_filters() {
    for value in [
        "Findings:\nAuthentication:\n  The login flow uses OAuth.\n  Tests cover it.\nNext steps.",
        "Keyboard:\n  Shortcuts work.\nAuthors:\n  The core team.\nDone.",
        "README:\n  Install with npm, then run the dev server.\nDone.",
        "PROMPT:\n  Summarise the attached notes.\nDATA:\n  rows 1 to 20\nDone.",
        "Design tokens:\n  --color-bg is reused in styles.css\nDone.",
        "Hotkeys:\n  Cmd+K opens search\nDone.",
        "Keys:\n  Arrow keys move the selection.\nCookies:\n  None are set.\nDone.",
        "Tokens:\n  Spacing tokens live in theme.ts\nDone.",
    ] {
        assert_eq!(sanitize_subagent_text(value), value);
        assert_eq!(sanitize_subagent_snapshot_text(value), value);
        let projector = make_projector("prose-block");
        let snap = begin_task(&projector, "prose-block", SubagentRole::Scout, "Prose block", value, "test-model");
        assert!(!snap.task_preview.contains("[REDACTED]"), "prose heading hidden in preview: {}", snap.task_preview);
    }
}

/// ts: a label block whose value is a lone opaque token stays out of the panel
#[test]
fn a_label_block_whose_value_is_a_lone_opaque_token_stays_out_of_the_panel() {
    let value = "DATA:\n  q8Zr2LmPx0Wv7Tn\nDone.";
    let safe = sanitize_subagent_snapshot_text(value);
    assert!(!safe.contains("q8Zr2LmPx0Wv7Tn"), "{safe}");
    assert!(safe.ends_with("\nDone."), "{safe}");
}

/// ts: filtering already-filtered text changes nothing
#[test]
fn filtering_already_filtered_text_changes_nothing() {
    let joined = SAFE_TASK_AND_MODEL_TEXT.join("\n");
    let mut samples: Vec<&str> = SAFE_TASK_AND_MODEL_TEXT.to_vec();
    samples.push(&joined);
    samples.push(IMPLEMENTER_TASK_WITH_LABEL_BLOCKS);
    samples.push("Use this config:\nAPI_KEY:\n  abcd1234efgh5678\nDone.");
    samples.push("api_key=actual-secret-value");
    samples.push("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.actual.signature");
    samples.push("Document [REDACTED] then token=actual-secret-value");
    for sample in samples {
        let once_t = sanitize_subagent_text(sample);
        assert_eq!(sanitize_subagent_text(&once_t), once_t, "{sample}");
        let once_s = sanitize_subagent_snapshot_text(sample);
        assert_eq!(sanitize_subagent_snapshot_text(&once_s), once_s, "{sample}");
    }
}

/// ts: a helper's saved words hide a whole private key block and keep the text around it
#[test]
fn a_helpers_saved_words_hide_a_whole_private_key_block_and_keep_the_text_around_it() {
    let key_begin = ["-----BEGIN", "OPENSSH", "PRIVATE", "KEY-----"].join(" ");
    let key_end = ["-----END", "OPENSSH", "PRIVATE", "KEY-----"].join(" ");
    let body0 = "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW";
    let body1 = "QyNTUxOQAAACDhLz4wKzN0bXhyZWFsa2V5bWF0ZXJpYWxub3RmYWtlAAAAoHN0dWZm";
    let value = format!("Found this in ~/.ssh:\n{key_begin}\n{body0}\n{body1}\n{key_end}\nDone.");
    let safe = sanitize_subagent_work_text(&value);
    assert!(!safe.contains(body0), "key body leaked: {safe}");
    assert!(!safe.contains(body1), "key body leaked: {safe}");
    assert!(!safe.contains("BEGIN OPENSSH"), "{safe}");
    assert!(safe.starts_with("Found this in ~/.ssh:\n"), "{safe}");
    assert!(safe.ends_with("\nDone."), "{safe}");
}

/// ts: a helper's saved words hide a private key cut off before its END line
#[test]
fn a_helpers_saved_words_hide_a_private_key_cut_off_before_its_end_line() {
    let key_begin = ["-----BEGIN", "OPENSSH", "PRIVATE", "KEY-----"].join(" ");
    let body0 = "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW";
    let body1 = "QyNTUxOQAAACDhLz4wKzN0bXhyZWFsa2V5bWF0ZXJpYWxub3RmYWtlAAAAoHN0dWZm";
    let value = format!("Found this:\n{key_begin}\n{body0}\n{}", &body1[..30]);
    let safe = sanitize_subagent_work_text(&value);
    assert!(!safe.contains(&body0[..24]), "{safe}");
    assert!(!safe.contains(&body1[..24]), "{safe}");
    assert!(safe.starts_with("Found this:\n"), "{safe}");
}

/// ts: a secret-named value on one line is hidden: ${JSON.stringify(text.slice(0, 24))}
#[test]
fn a_secret_named_value_on_one_line_is_hidden() {
    let cases = [
        ("Sign in with OTP: 731905 now.", "731905"),
        ("PIN=4821", "4821"),
        ("PASSCODE: 99812", "99812"),
        ("{\"cvv\": \"381\"}", "381"),
        ("CVV: 381", "381"),
        (
            "SEED: abandon ability able about above absent absorb abstract absurd abuse access accident",
            "abandon ability",
        ),
        ("- TOTP_SECRET=JBSWY3DPEHPK3PXP", "JBSWY3DPEHPK3PXP"),
    ];
    for (text, secret) in cases {
        let safe = sanitize_subagent_work_text(&format!("Setup notes.\n{text}\nDone."));
        assert!(!safe.contains(secret), "{secret} leaked: {safe}");
        assert!(safe.starts_with("Setup notes.\n"), "{safe}");
        assert!(safe.ends_with("\nDone."), "{safe}");
    }
}

/// ts: labels without a secret name, and secret words used in prose, survive the helper filter
#[test]
fn labels_without_a_secret_name_and_secret_words_used_in_prose_survive_the_helper_filter() {
    for value in [
        "NOTE: run the tests before the build.",
        "README: install with npm, then run the dev server.",
        "Design tokens: --color-bg is reused in styles.css",
        "Keys: arrow keys move the selection.",
        "Signature: see the docs for the request format.",
        "Private: these notes stay in the repo.",
        "The seed data lives in fixtures/seed.json.",
        "const pin = readPin();",
        "OTP: $OTP_FROM_ENV",
    ] {
        assert_eq!(sanitize_subagent_work_text(value), value);
    }
}

/// ts: a ${name}: block on the next lines is hidden by the parent, snapshot and helper filters
#[test]
fn a_name_block_on_the_next_lines_is_hidden_by_the_parent_snapshot_and_helper_filters() {
    for name in ["OTP", "PASSCODE", "CVV", "SEED", "mnemonic", "signature"] {
        let secret = if name == "SEED" || name == "mnemonic" {
            "abandon ability able about above absent absorb abstract absurd abuse access accident"
        } else {
            "z8Kq2Lm0Px7Wv"
        };
        let value = format!("Setup:\n{name}:\n  {secret}\nDone.");
        for safe in [
            sanitize_subagent_text(&value),
            sanitize_subagent_snapshot_text(&value),
            sanitize_subagent_work_text(&value),
        ] {
            assert!(!safe.contains(secret), "{name} leaked: {safe}");
            assert!(safe.starts_with("Setup:\n"), "{name}: {safe}");
            assert!(safe.ends_with("\nDone."), "{name}: {safe}");
        }
    }
}

/// ts: both halves of ${name} wrapped over two lines are hidden from the helper's words and the panel
#[test]
fn both_halves_of_wrapped_secrets_over_two_lines_are_hidden_from_helpers_words_and_panel() {
    let project_key = format!(
        "token=FAKEabcd0123456789FAKE {}\nEFAKEFAKEFAKEFAKEFAKE0123456789abcdef",
        ["sk", "proj", "FAKEFAK"].join("-")
    );
    let cases: Vec<(&str, &str, Vec<&str>)> = vec![
        (
            "a secret setting",
            "API_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail",
            vec!["FAKEabcd0123", "efgh9876543210"],
        ),
        (
            "a quoted value",
            "API_SECRET=\"FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail\"",
            vec!["FAKEabcd0123", "efgh9876543210"],
        ),
        (
            "an AWS secret key",
            "aws_secret_access_key=FAKEabcd0123456789FAKE\n0123FAKEfake0123FAKE",
            vec!["FAKEabcd0123", "0123FAKEfake"],
        ),
        (
            "a bearer header",
            "Authorization: Bearer FAKEabcd0123456789FAKE\nFAKEcontinuation0123456789abc",
            vec!["FAKEabcd0123", "FAKEcontinuation"],
        ),
        (
            "a JWT",
            "token=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIi\nOiJGQUtFMDEyMyJ9.FAKEsig0123456789abcdefFAKE",
            vec!["eyJhbGciOiJI", "OiJGQUtFMDEy", "FAKEsig0123"],
        ),
        ("a project key cut mid-token", project_key.as_str(), vec!["FAKEabcd0123", "EFAKEFAKEFAKE"]),
    ];
    for (name, text, halves) in cases {
        let input = format!("Found it:\n{text}\nDone.");
        for safe in [sanitize_subagent_work_text(&input), sanitize_subagent_snapshot_text(&input)] {
            for half in &halves {
                assert!(!safe.contains(half), "{name}: {half} leaked: {safe}");
            }
            assert!(safe.starts_with("Found it:\n"), "{name}: {safe}");
            assert!(safe.ends_with("\nDone."), "{name}: {safe}");
        }
    }
}

/// ts: a value wrapped over three lines, or with a space or no digit in its tail, is hidden from the helper's words and the panel
#[test]
fn a_value_wrapped_over_three_lines_or_with_a_space_or_no_digit_in_its_tail_is_hidden() {
    let key = ["sk", "proj", "FAKEFAKEFAKEFAKEFAKEFAKE0123456789abcdef"].join("-");
    let wrapped_key = format!("key {}\n{}\n{}", &key[..16], &key[16..32], &key[32..]);
    let cases: Vec<(&str, Vec<&str>)> = vec![
        (wrapped_key.as_str(), vec![&key[16..32], &key[32..]]),
        ("API_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEt\nail0123456789FAKEFAKE", vec!["efgh9876", "ail0123"]),
        ("API_SECRET=FAKEabcd0123456789FAKE\nefghijklmnopqrstuvwxyzFAKEtail", vec!["efghijklmnop"]),
        ("API_SECRET=FAKEabcd0123456789FAKE\nefgh9876 543210FAKEtail", vec!["efgh9876", "543210FAKE"]),
    ];
    for (text, pieces) in cases {
        let input = format!("{text}\nDone.");
        for safe in [sanitize_subagent_work_text(&input), sanitize_subagent_snapshot_text(&input)] {
            for piece in &pieces {
                assert!(!safe.contains(piece), "{piece} leaked: {safe}");
            }
            assert!(safe.ends_with("\nDone."), "{safe}");
        }
    }
}

/// ts: lines after a hidden path stay on the panel, while a wrapped key after a hidden credential still hides
#[test]
fn lines_after_a_hidden_path_stay_on_the_panel_while_a_wrapped_key_after_a_hidden_credential_still_hides() {
    for value in [
        "Updated /Users/sam/projects/app/src/config.ts\n3f9a0c1d2 fix tests\n7b8c9d0e1 add docs\n1a2b3c4d5 bump deps",
        "Repo at /Users/sam/projects/app\n550e8400-e29b-41d4-a716-446655440000 created",
        "Saved to /Users/sam/out.txt\nbuild2024 finished in 3s",
    ] {
        let panel = sanitize_subagent_snapshot_text(value);
        assert!(!panel.contains("/Users/sam"), "the panel hides the path: {panel}");
        let expected_tail: Vec<&str> = value.split('\n').skip(1).collect();
        for safe in [panel, sanitize_subagent_work_text(value)] {
            let actual_tail: Vec<&str> = safe.split('\n').skip(1).collect();
            assert_eq!(actual_tail, expected_tail, "{safe}");
        }
    }
    let wrapped = "Repo at /Users/sam/projects/app\nAPI_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail\nDone.";
    for safe in [sanitize_subagent_snapshot_text(wrapped), sanitize_subagent_work_text(wrapped)] {
        assert!(!safe.contains("FAKEabcd0123") && !safe.contains("efgh9876"), "{safe}");
        assert!(safe.ends_with("\nDone."), "{safe}");
    }
}

/// ts: a file path, file name or version after a hidden value stays readable in the helper's words
#[test]
fn a_file_path_file_name_or_version_after_a_hidden_value_stays_readable_in_the_helpers_words() {
    for (text, shown) in [
        ("API_SECRET=FAKEabcd0123456789FAKE\nsrc/config/env.ts\nDone.", "src/config/env.ts"),
        ("API_SECRET=FAKEabcd0123456789FAKE\nv2.3.1\nDone.", "v2.3.1"),
        ("password: FAKEpw0123\nREADME.md", "README.md"),
    ] {
        let safe = sanitize_subagent_work_text(text);
        assert!(!safe.contains("FAKEabcd0123") && !safe.contains("FAKEpw0123"), "{safe}");
        assert_eq!(safe.split('\n').nth(1), Some(shown), "{safe}");
    }
}

/// ts: token counts stay readable in the helper's words and the panel, while a key under the same name hides
#[test]
fn token_counts_stay_readable_in_the_helpers_words_and_the_panel_while_a_key_under_the_same_name_hides() {
    for value in [
        "max_tokens: 4096",
        "\"total_tokens\": 532",
        "input_tokens: 1,234",
        "maxTokens: 8192",
        "Set max_tokens: 4096 in the request",
    ] {
        assert_eq!(sanitize_subagent_work_text(value), value);
        assert_eq!(sanitize_subagent_snapshot_text(value), value);
    }
    assert_eq!(sanitize_subagent_work_text("prompt_tokens=88"), "prompt_tokens=88");
    for safe in [
        sanitize_subagent_work_text("max_tokens: sk-FAKEFAKEFAKEFAKEFAKE0123"),
        sanitize_subagent_snapshot_text("max_tokens: sk-FAKEFAKEFAKEFAKEFAKE0123"),
    ] {
        assert!(!safe.contains("FAKEFAKEFAKE"), "{safe}");
    }
}

/// ts: text after a hidden value keeps reading as text, including a closing code fence
#[test]
fn text_after_a_hidden_value_keeps_reading_as_text_including_a_closing_code_fence() {
    assert_eq!(sanitize_subagent_work_text("API_SECRET=FAKEabcd0123456789FAKE\nDone."), "API_SECRET=[REDACTED]\nDone.");
    let fenced =
        sanitize_subagent_work_text("```\nAPI_SECRET=FAKEabcd0123456789FAKE\n```\nSee src/config.ts for the loader.");
    assert_eq!(fenced, "```\nAPI_SECRET=[REDACTED]\n```\nSee src/config.ts for the loader.");
}

/// ts: a recovery phrase is hidden from the helper's words and the panel: ${JSON.stringify(text.slice(0, 18))}
#[test]
fn a_recovery_phrase_is_hidden_from_the_helpers_words_and_the_panel() {
    let numbered =
        FAKE_PHRASE.split(' ').enumerate().map(|(i, w)| format!("{}. {w}", i + 1)).collect::<Vec<_>>().join(" ");
    let variants = [
        format!("Seed phrase: {FAKE_PHRASE}"),
        format!("Recovery phrase: {FAKE_PHRASE}"),
        format!("- Backup phrase: {FAKE_PHRASE}"),
        format!("seed phrase:\n  {FAKE_PHRASE}"),
        format!("Seed: {FAKE_PHRASE}."),
        format!("recovery_phrase: {FAKE_PHRASE}"),
        format!("Recovery phrase: {numbered}"),
    ];
    for text in variants {
        let input = format!("Wallet notes.\n{text}\nDone.");
        for safe in [sanitize_subagent_work_text(&input), sanitize_subagent_snapshot_text(&input)] {
            for words in ["abandon ability", "absurd abuse", "access"] {
                assert!(!safe.contains(words), "{words} leaked: {safe}");
            }
            assert!(safe.starts_with("Wallet notes.\n"), "{safe}");
            assert!(safe.ends_with("\nDone."), "{safe}");
        }
    }
}

/// ts: a recovery phrase after a leading word, in another case or layout is hidden: ${JSON.stringify(text.slice(0, 22))}
#[test]
fn a_recovery_phrase_after_a_leading_word_in_another_case_or_layout_is_hidden() {
    let words: Vec<&str> = FAKE_PHRASE.split(' ').collect();
    let dot_num = words.iter().enumerate().map(|(i, w)| format!("{}.{w}", i + 1)).collect::<Vec<_>>().join(" ");
    let dash_num = words.iter().enumerate().map(|(i, w)| format!("{}-{w}", i + 1)).collect::<Vec<_>>().join(" ");
    let title_case = words
        .iter()
        .map(|w| {
            let mut ch = w.chars();
            let first = ch.next().unwrap().to_uppercase().to_string();
            format!("{first}{}", ch.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ");
    let num_lines = words.iter().enumerate().map(|(i, w)| format!("{}. {w}", i + 1)).collect::<Vec<_>>().join("\n");
    let raw_lines = words.join("\n");
    let half1 = words[..6].join(" ");
    let half2 = words[6..].join(" ");
    let variants = [
        format!("Secret recovery phrase: {FAKE_PHRASE}"),
        format!("My seed phrase: {FAKE_PHRASE}"),
        format!("Your recovery phrase: {FAKE_PHRASE}"),
        format!("Seed phrase: {dot_num}"),
        format!("Seed phrase: {dash_num}"),
        format!("Seed: {}", FAKE_PHRASE.to_uppercase()),
        format!("Seed: {title_case}"),
        format!("Seed words: {FAKE_PHRASE}"),
        format!("Mnemonic words: {FAKE_PHRASE}"),
        format!("Seed phrase:\n{num_lines}"),
        format!("SEED_PHRASE:\n{raw_lines}"),
        format!("Seed phrase:\n{half1}\n{half2}"),
        format!("Recovery phrase: {half1}\n{half2}"),
    ];
    for text in variants {
        let label = &text[..=text.find(':').unwrap()];
        let input = format!("Wallet notes.\n{text}\n\nDone.");
        for safe in [sanitize_subagent_work_text(&input), sanitize_subagent_snapshot_text(&input)] {
            let lower = safe.to_lowercase();
            for word in ["abandon", "absurd", "access"] {
                assert!(!lower.contains(word), "{word} leaked: {safe}");
            }
            assert!(safe.contains(label), "{label} lost: {safe}");
            assert!(safe.starts_with("Wallet notes.\n"), "{safe}");
            assert!(safe.ends_with("\nDone."), "{safe}");
        }
    }
}

/// ts: a phrase or code list on the lines under its name ends at the first line of other text
#[test]
fn a_phrase_or_code_list_on_the_lines_under_its_name_ends_at_the_first_line_of_other_text() {
    assert_eq!(
        sanitize_subagent_work_text(&format!("Seed phrase:\n{FAKE_PHRASE}\nthen we checked the balance")),
        "Seed phrase:\n[REDACTED]\nthen we checked the balance"
    );
    for value in [
        "Seed phrase:\nUse a hardware wallet.",
        "Recovery codes:\nNone yet.",
        "Seed words: pick twelve of them",
        "Recovery codes are stored in the vault.",
    ] {
        assert_eq!(sanitize_subagent_work_text(value), value);
        assert_eq!(sanitize_subagent_snapshot_text(value), value);
    }
}

/// ts: recovery codes on unindented lines under their name are hidden from the helper's words and the panel
#[test]
fn recovery_codes_on_unindented_lines_under_their_name_are_hidden_from_the_helpers_words_and_the_panel() {
    let value = "Recovery codes:\n1234-5678\n2345-6789\n\nStore them safely.";
    for safe in [sanitize_subagent_work_text(value), sanitize_subagent_snapshot_text(value)] {
        assert_eq!(safe, "Recovery codes:\n[REDACTED]\n\nStore them safely.");
    }
}

/// ts: recovery codes are hidden from the helper's words and the panel
#[test]
fn recovery_codes_are_hidden_from_the_helpers_words_and_the_panel() {
    let value = "Recovery codes: FAKE-1a2b3c FAKE-4d5e6f";
    for safe in [sanitize_subagent_work_text(value), sanitize_subagent_snapshot_text(value)] {
        assert!(!safe.contains("1a2b3c") && !safe.contains("4d5e6f"), "{safe}");
        assert!(safe.starts_with("Recovery codes: "), "{safe}");
    }
}

/// ts: the panel hides the same one-line secret values as the helper's saved words
#[test]
fn the_panel_hides_the_same_one_line_secret_values_as_the_helpers_saved_words() {
    for (value, secret) in [
        ("private_key: FAKEprivFAKEpriv0123", "FAKEpriv"),
        ("Signature: FAKEsigDEADBEEF0123", "FAKEsig"),
        ("\"otp\": \"731905\"", "731905"),
        ("\"cvv\": \"381\"", "381"),
    ] {
        for safe in [sanitize_subagent_work_text(value), sanitize_subagent_snapshot_text(value)] {
            assert!(!safe.contains(secret), "{secret} leaked: {safe}");
        }
    }
    assert_eq!(sanitize_subagent_snapshot_text("Passcode: 482913 then press OK"), "Passcode: [REDACTED] then press OK");
}

/// ts: short secret names still hide real codes, wherever they sit on the line
#[test]
fn short_secret_names_still_hide_real_codes_wherever_they_sit_on_the_line() {
    for (value, expected) in [
        ("OTP: 731905", "OTP: [REDACTED]"),
        ("PIN: 4821", "PIN: [REDACTED]"),
        ("CVV: 123", "CVV: [REDACTED]"),
        ("Passcode: 482913", "Passcode: [REDACTED]"),
        ("OTP: 731905 (expires in 5 min)", "OTP: [REDACTED] (expires in 5 min)"),
        ("The CVV: 123 test card works", "The CVV: [REDACTED] test card works"),
        ("seed: FAKEabcdef0123456789xyz", "seed: [REDACTED]"),
        ("totp: jbswy3dpehpk3pxp", "totp: [REDACTED]"),
        ("otp: fakeotpcode", "otp: [REDACTED]"),
        ("Signature: abcdef0123456789", "Signature: [REDACTED]"),
        ("pin: hunter", "pin: [REDACTED]"),
        ("PIN code: 4821", "PIN code: [REDACTED]"),
        ("PIN number: 4821", "PIN number: [REDACTED]"),
        ("My PIN: 4821", "My PIN: [REDACTED]"),
    ] {
        assert_eq!(sanitize_subagent_work_text(value), expected);
        let prefix = &expected[..expected.find("[REDACTED").unwrap()];
        let panel = sanitize_subagent_snapshot_text(value);
        assert!(panel.starts_with(&format!("{prefix}[REDACTED")), "{panel}");
        let raw_tok = value[prefix.len()..].split(' ').next().unwrap();
        assert!(!panel.contains(raw_tok), "{panel}");
    }
}

/// ts: prose and config that only mention a short secret name, a random seed or a signature type survive the helper filter
#[test]
fn prose_and_config_that_only_mention_a_short_secret_name_survive_the_helper_filter() {
    for value in [
        "OTP: sent by SMS",
        "the OTP flow sends a code. OTP: the user enters it on the next screen.",
        "CVV: 3 digits on the back",
        "\"seed\": 1337",
        "seed=1234 gives repeatable shuffles",
        "Seed: 12345",
        "random_seed: 42",
        "SEED=42",
        "signature: \"sha256\"",
        "otp: 'string'",
        "PIN: required for unlock",
        "Passcode: 6 digits",
        "totp: string",
        "cvv: string;",
        "Signature: see the docs",
        "PIN code: see the docs",
        "Use the PIN code flow for kiosks.",
    ] {
        assert_eq!(sanitize_subagent_work_text(value), value);
    }
}

// rust-only: a backslash before text that is not an escape, in the middle of a character or not.
#[test]
fn text_after_a_backslash_that_is_no_escape_is_kept() {
    for text in ["regex \\u文件 test", "LaTeX \\x→y", "see D:\\user数据 folder", "\\u12é", "\\x+1 \\u+123"] {
        for shown in
            [sanitize_subagent_text(text), redact_private_fork_text(text), sanitize_subagent_snapshot_text(text)]
        {
            assert!(!shown.is_empty(), "{text}");
        }
        assert_eq!(sanitize_subagent_text(text), text);
    }
}

// rust-only: main's `sanitizeSubagentText` normalizes first; a full-width colon or an invisible
// character hides nothing.
#[test]
fn a_secret_behind_compatibility_or_invisible_characters_is_masked() {
    let secret = "q7Zp0xW3vN8mT2";
    register_secret_values("subagent-invisible-test", ["k4Rt9yB6cL1sH5"]);
    for text in [
        format!("Password：{secret}"),
        format!("我的 API key：{secret} 请用它"),
        format!("OPENAI_API_KEY＝{secret}"),
        format!("pass\u{200b}word: {secret}"),
        format!("botToken: '{secret}'"),
        format!("DB_PASS={secret}"),
        "echo k4Rt9y\u{200b}B6cL1sH5".to_owned(),
        "echo k4Rt9yB6cL1sH5".to_owned(),
    ] {
        let fork = redact_private_fork_text(&text);
        assert!(!fork.contains(secret) && !fork.contains("k4Rt9y"), "{text}: {fork}");
        if text.contains(secret) {
            let shown = sanitize_subagent_text(&text);
            assert!(!shown.contains(secret), "{text}: {shown}");
        }
    }
    clear_secret_group("subagent-invisible-test");
}
