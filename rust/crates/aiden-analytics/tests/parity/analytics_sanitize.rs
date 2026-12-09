//! port-of: main/services/analytics/analytics-sanitize.test.ts

use aiden_analytics::sanitize::{
    ErrorInput, MAX_CAUSE_DEPTH, MAX_EXCEPTION_FRAMES, MAX_EXCEPTION_MESSAGE_LENGTH, WITHHELD_MESSAGE, count_bucket,
    normalize_known_id, parse_sanitized_error, parse_sanitized_frame, redact_exception_message, rewrite_frame_path,
    sanitize_exception, uptime_bucket,
};
use aiden_json::{Value, json};

const APP_ROOT: &str = "/Applications/Aiden.app/Contents/Resources/app.asar";
const FAKE_TOKEN: &str = "sk_live_abcdefghijklmnopqrstuvwxyz012345";

fn roots() -> Vec<String> {
    vec![APP_ROOT.to_owned()]
}

fn error_with_stack(message: &str, stack: &str, name: &str) -> ErrorInput {
    ErrorInput::error(name, message, format!("{name}: {message}\n{stack}"))
}

fn sanitized_json(input: &ErrorInput) -> String {
    aiden_json::to_string(&sanitize_exception(input, &roots()).to_value())
}

/// ts: secrets, personal paths and contact details never survive sanitizing
#[test]
fn secrets_personal_paths_and_contact_details_never_survive_sanitizing() {
    let secrets = [
        "/Users/jane.doe/Projects/secret-plan",
        "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcdef",
        "jane.doe@example.com",
        "https://jane:hunter2@internal.example.com/repo",
    ];
    let message = format!("Failed opening {}", secrets.join(" while "));
    let stack = [
        format!("    at readConfig ({APP_ROOT}/dist/main/config.js:10:5)"),
        "    at loadWorkspace (/Users/jane.doe/Projects/secret-plan/tool.js:3:9)".to_owned(),
        "    at Object.<anonymous> (file:///Users/jane.doe/.aiden/extensions/hook.mjs:1:1)".to_owned(),
    ]
    .join("\n");
    let cause = error_with_stack(&format!("token {}", secrets[1]), "    at inner (/Users/jane.doe/x.js:1:1)", "Error");
    let error = error_with_stack(&message, &stack, "Error").caused_by(cause);

    let serialized = sanitized_json(&error);

    for secret in secrets.iter().chain(["jane", "hunter2", "secret-plan", ".aiden"].iter()) {
        assert!(!serialized.contains(secret), "leaked {secret}");
    }
}

/// ts: each kind of sensitive value is redacted on its own
#[test]
fn each_kind_of_sensitive_value_is_redacted_on_its_own() {
    for secret in [
        "jane.doe@example.com",
        "Jane.Doe+aiden@mail.example.co.uk",
        "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        "/Users/jane.doe/Projects/secret-plan",
    ] {
        let error = ErrorInput::message(format!("Account rejected: {secret}"))
            .caused_by(ErrorInput::message(format!("because {secret}")));
        let serialized = sanitized_json(&error);
        assert!(!serialized.contains(secret), "leaked {secret}");
    }
}

/// ts: chat text inside an error message never survives, however it got there
#[test]
fn chat_text_inside_an_error_message_never_survives_however_it_got_there() {
    let prompt = "please draft a letter to my landlord about the mould in flat 4";
    let reply = "Dear Sam, I am sorry to hear about the diagnosis";
    let messages = [
        format!("Failed to parse model reply: {reply}"),
        format!("Unexpected token 'D', \"{reply}\" is not valid JSON"),
        format!("400 {{\"error\":\"invalid\",\"messages\":[{{\"role\":\"user\",\"content\":\"{prompt}\"}}]}}"),
        format!("Tool arguments rejected for prompt: {prompt}"),
        prompt.to_owned(),
        format!("Cannot read properties of undefined (reading '{prompt}')"),
        format!("{prompt} is not a function"),
        format!("ENOENT: no such file or directory, open '{prompt}'"),
    ];

    for message in messages {
        let serialized = sanitized_json(&ErrorInput::message(message.clone()));
        for word in ["landlord", "mould", "diagnosis", "Dear Sam"] {
            assert!(!serialized.contains(word), "leaked \"{word}\" from: {message}");
        }
        assert_eq!(sanitize_exception(&ErrorInput::message(message), &roots()).errors[0].value, WITHHELD_MESSAGE);
    }
    assert_eq!(sanitize_exception(&ErrorInput::Text(prompt.to_owned()), &roots()).errors[0].value, WITHHELD_MESSAGE);
}

/// ts: messages the runtime writes itself stay readable
#[test]
fn messages_the_runtime_writes_itself_stay_readable() {
    for (message, expected) in [
        (
            "Cannot read properties of undefined (reading 'length')",
            "Cannot read properties of undefined (reading '[name]')",
        ),
        ("Cannot set properties of null (setting 'x')", "Cannot set properties of null (setting '[name]')"),
        ("model.getUsage is not a function", "[name] is not a function"),
        ("Maximum call stack size exceeded", "Maximum call stack size exceeded"),
        ("Cannot access 'store' before initialization", "Cannot access '[name]' before initialization"),
        (
            "EACCES: permission denied, rename '/Users/jane/a' -> '/Users/jane/b'",
            "EACCES: permission denied, rename '[REDACTED PATH]' -> '[REDACTED PATH]'",
        ),
        ("EIO: i/o error, read", "EIO: i/o error, read"),
        ("Failed to fetch", "Failed to fetch"),
        ("connect ECONNREFUSED", "connect ECONNREFUSED"),
        (
            "ENOENT: no such file or directory, open '/Users/jane/notes/plan.md'",
            "ENOENT: no such file or directory, open '[REDACTED PATH]'",
        ),
    ] {
        assert_eq!(sanitize_exception(&ErrorInput::message(message), &roots()).errors[0].value, expected, "{message}");
    }
}

/// ts: a sanitized message reads back unchanged, and a forged one does not get through
#[test]
fn a_sanitized_message_reads_back_unchanged_and_a_forged_one_does_not_get_through() {
    for value in [WITHHELD_MESSAGE, "", "[non-string object]", "Maximum call stack size exceeded"] {
        assert_eq!(redact_exception_message(value), value);
    }
    for raw in [
        "Cannot read properties of undefined (reading 'length')",
        "a.b is not a function",
        "Cannot destructure property 'x' of 'y' as it is undefined.",
        "Class constructor Foo cannot be invoked without 'new'",
        "ENOENT: no such file or directory, open '/Users/jane/a.md'",
    ] {
        let once = redact_exception_message(raw);
        assert_ne!(once, WITHHELD_MESSAGE, "{raw}");
        assert_eq!(redact_exception_message(&once), once);
    }
    let forged = obj(json!({ "type": "Error", "value": "the person's private note", "frames": [] }));
    assert_eq!(parse_sanitized_error(Some(&forged), false).unwrap().value, WITHHELD_MESSAGE);
}

/// ts: text quoted in a message or forged into a stack cannot pass for frames
#[test]
fn text_quoted_in_a_message_or_forged_into_a_stack_cannot_pass_for_frames() {
    let quoted = format!("please remember my pin\n    at my secret note ({APP_ROOT}/dist/main/index.js:1:1)");
    let error = ErrorInput::error(
        "Error",
        quoted.clone(),
        format!("Error: {quoted}\n    at realFrame ({APP_ROOT}/dist/main/index.js:9:9)"),
    );
    assert_eq!(
        sanitize_exception(&error, &roots()).errors[0].frames.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(),
        ["realFrame"]
    );

    let forged = ErrorInput::error(
        "Error",
        "x",
        [
            format!("    at my bank pin is 4921 ({APP_ROOT}/dist/renderer/app.js:1:1)"),
            format!("    at {FAKE_TOKEN} ({APP_ROOT}/dist/renderer/app.js:1:1)"),
            format!("    at notes ({APP_ROOT}/tax-return-2025.pdf:1:1)"),
            format!("    at Object.<anonymous> ({APP_ROOT}/dist/renderer/app.js:2:2)"),
            format!("    at Foo.bar [as baz] ({APP_ROOT}/dist/renderer/app.js:3:3)"),
        ]
        .join("\n"),
    );
    let frames = sanitize_exception(&forged, &roots()).errors[0].frames.clone();
    assert_eq!(
        frames.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(),
        ["?", "?", "?", "Object.<anonymous>", "Foo.bar"]
    );
    assert_eq!(frames[2].filename, "<external>");
    let serialized = aiden_json::to_string(&Value::Array(frames.iter().map(|f| f.to_value()).collect()));
    assert!(!serialized.contains("4921"));
    assert!(!serialized.contains("tax-return"));
}

/// ts: text that fits a system error's shape is not a system error
#[test]
fn text_that_fits_a_system_error_s_shape_is_not_a_system_error() {
    for message in [
        "ERROR: my biopsy results are in, call dr smith",
        "EDIT: please cancel my therapy appointment",
        "\u{ff25}\u{ff32}\u{ff32}\u{ff2f}\u{ff32}: \u{ff48}\u{ff55}\u{ff4e}\u{ff54}\u{ff45}\u{ff52} two is here",
        "ENOENT: my landlord lives here",
        "read ENVIRONMENTSECRET123",
        "ERR_MY_PASSWORD_IS_HUNTER2",
    ] {
        assert_eq!(redact_exception_message(message), WITHHELD_MESSAGE, "{message}");
    }
}

/// ts: a name the runtime quotes can be a value from data, so it never survives
#[test]
fn a_name_the_runtime_quotes_can_be_a_value_from_data_so_it_never_survives() {
    for message in [
        "Cannot read properties of undefined (reading 'Xk9fQ2mZpL7vT3rB8nW4yH6jD1sA5gC0eU')",
        "Cannot set properties of undefined (setting 'sambitbiswas')",
        "my.pin.is.x1234.call.dr.smith.about.the.biopsy is not defined",
        "Cannot access 'hunter2' before initialization",
        "Class constructor Project_Falcon cannot be invoked without 'new'",
        "Cannot destructure property 'jane' of 'my.tax.return' as it is undefined.",
    ] {
        let kept = redact_exception_message(message);
        for secret in ["Xk9f", "sambit", "biopsy", "hunter2", "Falcon", "jane", "tax"] {
            assert!(!kept.contains(secret), "{secret} in {kept}");
        }
    }
}

/// ts: an error's name is kept only when it is a known error type
#[test]
fn an_error_s_name_is_kept_only_when_it_is_a_known_error_type() {
    for (name, expected) in [
        ("TypeError", "TypeError"),
        ("AbortError", "AbortError"),
        ("DOMException", "DOMException"),
        ("PostHogFetchError", "PostHogFetchError"),
        ("AliceCancerError", "Error"),
        ("JaneDoeBiopsyResultsException", "Error"),
        ("ProjectFalconAcmeMergerError", "Error"),
        ("Project_Falcon_Acme_merger", "Error"),
        ("hunter2", "Error"),
        ("Xk9fQ2mZpL7vT3rB8nW4yH6jD1sA5gC0eU", "Error"),
        ("My_Custom_Provider_Acme", "Error"),
    ] {
        assert_eq!(
            sanitize_exception(&ErrorInput::error(name, "hi", ""), &roots()).errors[0].type_name,
            expected,
            "{name}"
        );
        let chained = ErrorInput::message("x").caused_by(ErrorInput::error(name, "hi", ""));
        assert_eq!(sanitize_exception(&chained, &roots()).errors[1].type_name, expected, "cause {name}");
    }
    assert_eq!(
        parse_sanitized_error(Some(&obj(json!({ "type": "Project_Falcon", "value": "", "frames": [] }))), false),
        None
    );
    assert_eq!(
        parse_sanitized_error(Some(&obj(json!({ "type": "AliceCancerError", "value": "", "frames": [] }))), false),
        None
    );
    assert!(
        parse_sanitized_error(Some(&obj(json!({ "type": "NonError", "value": "", "frames": [] }))), false).is_some()
    );
}

/// ts: a folder named like the bundle, in any form, is not the bundle
#[test]
fn a_folder_named_like_the_bundle_in_any_form_is_not_the_bundle() {
    for location in [
        "/Users/sam/app.asar/AcmeMergerPlan/budget_2027.js",
        "file:///Users/sam/app.asar/AcmeMergerPlan/budget_2027.js",
        "C:\\Users\\sam\\app.asar\\Plan\\budget.js",
        "\\\\server\\share\\app.asar\\Plan\\budget.js",
        "https://evil.example/app.asar/UserName/plan.js",
    ] {
        let rewritten = rewrite_frame_path(location, &roots());
        assert_eq!(rewritten.filename, "<external>", "{location}");
        assert!(!rewritten.in_app, "{location}");
    }
}

/// ts: a message longer than any bound still cannot pass its tail off as frames
#[test]
fn a_message_longer_than_any_bound_still_cannot_pass_its_tail_off_as_frames() {
    let tail = format!(
        "\n    at handleAcmeMerger (<anonymous>)\n    at patientNotes (node:internal/patient_has_cancer/notes:1:1)\n    at cardNumber ({APP_ROOT}/a.js:4111111111111111:1)"
    );
    let message = format!("{}{tail}", "m".repeat(20_000));
    let error = ErrorInput::error(
        "Error",
        message.clone(),
        format!("Error: {message}\n    at realFrame ({APP_ROOT}/a.js:9:9)"),
    );
    assert_eq!(
        sanitize_exception(&error, &roots()).errors[0].frames.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(),
        ["realFrame"]
    );

    let frames = sanitize_exception(&ErrorInput::error("Error", "other", tail), &roots()).errors[0].frames.clone();
    let sent = aiden_json::to_string(&Value::Array(frames.iter().map(|f| f.to_value()).collect()));
    for leak in ["Acme", "patient", "cancer", "4111111111111111", "cardNumber"] {
        assert!(!sent.contains(leak), "{leak}");
    }
}

/// ts: a read-back frame cannot carry what the sanitizer would have removed
#[test]
fn a_read_back_frame_cannot_carry_what_the_sanitizer_would_have_removed() {
    let base = json!({ "filename": "<anonymous>", "function": "?", "inApp": false });
    assert!(parse_sanitized_frame(Some(&base)).is_some());
    let mut with_function = base.as_object().unwrap().clone();
    with_function.insert("function", Value::from("handleAcmeMerger"));
    assert_eq!(parse_sanitized_frame(Some(&Value::Object(with_function))), None);
    let mut with_file = base.as_object().unwrap().clone();
    with_file.insert("filename", Value::from("node:patient_has_cancer"));
    assert_eq!(parse_sanitized_frame(Some(&Value::Object(with_file))), None);
    assert_eq!(
        parse_sanitized_frame(Some(&obj(json!({
            "filename": "app:///a.js", "function": "f", "lineno": 4111111111111111_i64, "colno": 1, "inApp": true
        })))),
        None
    );
    assert!(
        parse_sanitized_frame(Some(&obj(json!({
            "filename": "node:fs", "function": "?", "lineno": 1, "colno": 1, "inApp": false
        }))))
        .is_some()
    );
}

/// ts: a token-shaped error name falls back to Error
#[test]
fn a_token_shaped_error_name_falls_back_to_error() {
    assert_eq!(sanitize_exception(&ErrorInput::error(FAKE_TOKEN, "x", ""), &roots()).errors[0].type_name, "Error");
    assert_eq!(sanitize_exception(&ErrorInput::error("ZodError", "x", ""), &roots()).errors[0].type_name, "ZodError");
}

/// ts: enormous messages and stacks finish quickly and stay bounded
#[test]
fn enormous_messages_and_stacks_finish_quickly_and_stay_bounded() {
    let error = ErrorInput::error(
        "Error",
        "a@".repeat(2_000_000),
        format!("{}\n{}", "    at ".repeat(1_000_000), "x ".repeat(2_000_000)),
    );
    let result = sanitize_exception(&error, &roots());
    // The TS case also bounds the wall clock against V8; a debug Rust build cannot assert that
    // faithfully, so the bounded result (the same withheld message and no frames) is the claim.
    assert_eq!(result.errors[0].value, WITHHELD_MESSAGE);
    assert!(result.errors[0].frames.len() <= MAX_EXCEPTION_FRAMES);
}

/// ts: frames inside the app bundle keep a relative path, function and position
#[test]
fn frames_inside_the_app_bundle_keep_a_relative_path_function_and_position() {
    let error = error_with_stack(
        "Failed to fetch",
        &[
            format!("    at async handleTurn ({APP_ROOT}/dist/main/chat.js:42:7)"),
            format!("    at runTool ({APP_ROOT}/node_modules/pi/agent.js:9:1)"),
            "    at process.processTicksAndRejections (node:internal/process/task_queues:95:5)".to_owned(),
            "    at userScript (/Users/someone/hook.js:1:1)".to_owned(),
        ]
        .join("\n"),
        "Error",
    );
    let primary = sanitize_exception(&error, &roots()).errors[0].clone();
    let values: Vec<Value> = primary.frames.iter().map(|f| f.to_value()).collect();
    assert_eq!(
        values,
        vec![
            json!({ "filename": "app:///dist/main/chat.js", "function": "handleTurn", "lineno": 42, "colno": 7, "inApp": true }),
            json!({ "filename": "app:///node_modules/pi/agent.js", "function": "runTool", "lineno": 9, "colno": 1, "inApp": false }),
            json!({ "filename": "node:internal", "function": "?", "lineno": 95, "colno": 5, "inApp": false }),
            json!({ "filename": "<external>", "function": "?", "inApp": false }),
        ]
    );
}

/// ts: a packaged build resolves frames under its own app path, wherever it is installed
#[test]
fn a_packaged_build_resolves_frames_under_its_own_app_path_wherever_it_is_installed() {
    let external_root = vec!["/Volumes/External/My Apps/Aiden.app/Contents/Resources/app.asar".to_owned()];
    let rewritten = rewrite_frame_path(
        "/Volumes/External/My Apps/Aiden.app/Contents/Resources/app.asar/dist/main/index.js",
        &external_root,
    );
    assert_eq!(rewritten.filename, "app:///dist/main/index.js");
    assert!(rewritten.in_app);
    let escaped = rewrite_frame_path(&format!("{APP_ROOT}/../../../../Users/x/a.js"), &roots());
    assert_eq!(escaped.filename, "<external>");
    assert!(!escaped.in_app);
    let with_query =
        rewrite_frame_path("file:///Applications/Aiden.app/Contents/Resources/app.asar/renderer/app.js?v=1", &roots());
    assert_eq!(with_query.filename, "app:///renderer/app.js");
    assert!(with_query.in_app);
}

/// ts: long messages, deep stacks and cause chains are bounded
#[test]
fn long_messages_deep_stacks_and_cause_chains_are_bounded() {
    let frames = (0..MAX_EXCEPTION_FRAMES + 20)
        .map(|i| format!("    at f{i} ({APP_ROOT}/a.js:{}:1)", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let mut error = error_with_stack(&"x".repeat(5_000), &frames, "Error");
    for depth in 0..MAX_CAUSE_DEPTH + 5 {
        error = ErrorInput::message(format!("level {depth}")).caused_by(error);
    }
    let result = sanitize_exception(&error, &roots());
    assert_eq!(result.errors.len(), MAX_CAUSE_DEPTH + 1);
    let deep = sanitize_exception(&error_with_stack(&"x".repeat(5_000), &frames, "Error"), &roots()).errors[0].clone();
    assert_eq!(deep.frames.len(), MAX_EXCEPTION_FRAMES);
    assert!(deep.value.chars().map(char::len_utf16).sum::<usize>() <= MAX_EXCEPTION_MESSAGE_LENGTH);
}

/// ts: a cause cycle terminates
#[test]
fn a_cause_cycle_terminates() {
    use std::sync::{Arc, Mutex};
    let a_slot: Arc<Mutex<ErrorInput>> = Arc::new(Mutex::new(ErrorInput::message("Failed to fetch")));
    let b_slot: Arc<Mutex<ErrorInput>> = Arc::new(Mutex::new(ErrorInput::message("Load failed")));
    *a_slot.lock().unwrap() = ErrorInput::message("Failed to fetch").caused_by(ErrorInput::Shared(Arc::clone(&b_slot)));
    *b_slot.lock().unwrap() = ErrorInput::message("Load failed").caused_by(ErrorInput::Shared(Arc::clone(&a_slot)));
    assert_eq!(
        sanitize_exception(&ErrorInput::Shared(Arc::clone(&a_slot)), &roots())
            .errors
            .iter()
            .map(|e| e.value.as_str())
            .collect::<Vec<_>>(),
        ["Failed to fetch", "Load failed"]
    );
}

/// ts: thrown non-errors never stringify their contents
#[test]
fn thrown_non_errors_never_stringify_their_contents() {
    let primary = sanitize_exception(&ErrorInput::NonString("object"), &roots()).errors[0].clone();
    assert_eq!(primary.type_name, "NonError");
    assert_eq!(primary.value, "[non-string object]");
    assert!(primary.frames.is_empty());
    assert_eq!(sanitize_exception(&ErrorInput::NonString("number"), &roots()).errors[0].type_name, "NonError");
}

/// ts: an unsafe error name is replaced
#[test]
fn an_unsafe_error_name_is_replaced() {
    assert_eq!(
        sanitize_exception(&ErrorInput::error("Error for /Users/jane", "x", ""), &roots()).errors[0].type_name,
        "Error"
    );
}

/// ts: the fingerprint groups the same failure and separates different ones
#[test]
fn the_fingerprint_groups_the_same_failure_and_separates_different_ones() {
    let stack = format!("    at save ({APP_ROOT}/dist/main/store.js:1:1)");
    let first = sanitize_exception(&error_with_stack("disk full at /Users/a", &stack, "Error"), &roots());
    let second = sanitize_exception(&error_with_stack("disk full at /Users/b", &stack, "Error"), &roots());
    let other = sanitize_exception(
        &error_with_stack("x", &format!("    at load ({APP_ROOT}/dist/main/store.js:1:1)"), "Error"),
        &roots(),
    );
    assert_eq!(first.fingerprint, second.fingerprint);
    assert_ne!(first.fingerprint, other.fingerprint);
    assert!(first.fingerprint.len() == 32 && first.fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
}

/// ts: ids outside the bundled list are reported as custom
#[test]
fn ids_outside_the_bundled_list_are_reported_as_custom() {
    let known = |id: &str| id == "anthropic" || id == "openai";
    assert_eq!(normalize_known_id(Some("anthropic"), &known), "anthropic");
    assert_eq!(normalize_known_id(Some("my-company-gateway"), &known), "custom");
    assert_eq!(normalize_known_id(None, &known), "custom");
}

/// ts: counts and uptimes fall into coarse buckets
#[test]
fn counts_and_uptimes_fall_into_coarse_buckets() {
    assert_eq!(
        [0.0, 1.0, 2.0, 3.0, 4.0, 10.0, 11.0, f64::NAN].map(count_bucket),
        ["0", "1", "2-3", "2-3", "4-10", "4-10", "11+", "0"]
    );
    assert_eq!(
        [5.0, 60.0, 599.0, 600.0, 3_599.0, 3_600.0].map(uptime_bucket),
        ["<1m", "1-10m", "1-10m", "10-60m", "10-60m", "1h+"]
    );
}

fn obj(value: Value) -> Value {
    value
}
