//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! The v0.5 Bot cases: sessions, activity, hand-offs, issues, images, messaging, access requests,
//! plans, the allowed list, host-feed rows and session pages, against the shared fixture and the
//! OpenAPI schemas. `undefined` members of the TypeScript samples have no JSON spelling; those
//! samples are the ones with the key removed, where the parser requires the key.

use aiden_json::{Object, Value, json};
use aiden_remote_proto::ProtoError;
use aiden_remote_proto::agent_roster::CHAT_MAX_PREVIOUS_TURNS;
use aiden_remote_proto::bot::fixture::{BotContractFixture, parse_bot_contract_fixture};
use aiden_remote_proto::bot::session::{
    parse_bot_access_answer_receipt, parse_bot_access_answer_request, parse_bot_access_request, parse_bot_allowed_list,
    parse_bot_approval, parse_bot_handoff, parse_bot_handoff_answer_request, parse_bot_handoff_open_on_mac_receipt,
    parse_bot_issue, parse_bot_issue_act_receipt, parse_bot_issue_act_request, parse_bot_issue_list,
    parse_bot_message_request, parse_bot_plan, parse_bot_plan_respond_request, parse_bot_queued_withdraw_receipt,
    parse_bot_routine_notification_list, parse_bot_session, parse_bot_session_activity, parse_bot_session_entries_page,
    parse_bot_session_entry, parse_bot_session_event,
};
use aiden_remote_proto::bot::{
    BOT_ACTIVITY_PHASES, BOT_ALLOWED_CONTRACT_REVISION, BOT_AVATAR_COLOR_HEX, BOT_AVATAR_COLORS, BOT_AVATAR_FACE_HEX,
    BOT_FEED_PREVIEW_CONTRACT_REVISION, BOT_HANDOFFS_CONTRACT_REVISION, BOT_IMAGES_CONTRACT_REVISION, BOT_ISSUE_MAX,
    BOT_MEMORY_TEXT_MAX_CHARS, BOT_MESSAGING_CONTRACT_REVISION, BOT_NEEDS_YOU_CONTRACT_REVISION,
    BOT_PLANS_CONTRACT_REVISION, BOT_SESSION_PAGES_CONTRACT_REVISION, LIVE_VOICE_CONTRACT_REVISION,
    SPENDING_LIMITS_CONTRACT_REVISION, VOICE_INPUT_CONTRACT_REVISION, bot_activity_display, bot_elapsed_label,
    parse_bot_detail, parse_bot_identity_patch_request, parse_bot_messaging_settings, parse_bot_spending_list,
    parse_bot_summary, parse_host_feed_bot, parse_spending_summary,
};
use aiden_remote_proto::contract_fixture::{ContractFixture, parse_aiden_remote_contract_fixture};
use aiden_remote_proto::dto::ServerHost;
use aiden_remote_proto::dto::StreamInputQueue;
use aiden_remote_proto::fork::parse_device_capabilities_update_request;
use aiden_remote_proto::host_feed_fixture::{HOST_FEED_EVENT_TYPES, RUN_STATES};
use aiden_remote_proto::limits::{
    CONTRACT_REVISION, MAX_CHAT_MESSAGES, MAX_JSON_RESPONSE_BYTES, MAX_SERVER_FEATURE_LENGTH, MAX_SERVER_FEATURES,
    PHONE_DIRECTION_CONTRACT_REVISION, PROTOCOL_VERSION,
};
use aiden_remote_proto::live_voice::parse_live_voice_event;
use aiden_remote_proto::phone_direction::{
    WORKSPACE_ARTIFACT_LIST_MAX, aiden_remote_server_host, parse_aiden_remote_server_host, parse_keep_awake_status,
    parse_workspace_artifact_list,
};
use aiden_remote_proto::run_events::RUN_EVENT_TYPES;
use aiden_remote_proto::sse::StreamEvent;
use aiden_remote_proto::tokens::{
    Capability, HOST_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, NEGOTIABLE_CAPABILITIES, OPT_IN_CAPABILITIES,
    SIMULATOR_CAPABILITIES,
};

fn json_file(relative: &str) -> Value {
    let text = aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/{relative}"));
    aiden_json::parse(&text).unwrap()
}

fn contract() -> Value {
    json_file("fixtures/contract.json")
}

/// The fixture parser's own message must match; a panic or another refusal never counts.
#[track_caller]
fn refuses<T>(result: Result<T, ProtoError>, needle: &str) {
    match result {
        Ok(_) => panic!("expected a refusal containing {needle:?}"),
        Err(error) => assert!(error.message().contains(needle), "{:?} does not contain {needle:?}", error.message()),
    }
}

/// `{ ...base, ...change }`.
fn with(base: &Value, change: Value) -> Value {
    let mut out = base.as_object().unwrap().clone();
    for (key, value) in change.as_object().unwrap() {
        out.insert(key.as_str(), value.clone());
    }
    Value::Object(out)
}

/// `const { [key]: _, ...rest } = base`.
fn without(base: &Value, key: &str) -> Value {
    let mut out: Object = base.as_object().unwrap().clone();
    assert!(out.remove(key).is_some(), "the sample carries {key}");
    Value::Object(out)
}

fn at<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(value, |value, key| {
        match key.parse::<usize>() {
            Ok(index) => value.as_array().and_then(|items| items.get(index)),
            Err(_) => value.get(key),
        }
        .unwrap_or_else(|| panic!("no {key} in {path}"))
    })
}

fn at_mut<'a>(value: &'a mut Value, path: &str) -> &'a mut Value {
    path.split('.').fold(value, |value, key| match key.parse::<usize>() {
        Ok(index) => &mut value.as_array_mut().unwrap()[index],
        Err(_) => value.as_object_mut().unwrap().get_mut(key).unwrap(),
    })
}

fn set(value: &mut Value, path: &str, key: &str, to: Value) {
    at_mut(value, path).as_object_mut().unwrap().insert(key, to);
}

fn list<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    at(value, path).as_array().unwrap()
}

fn text<'a>(value: &'a Value, path: &str) -> &'a str {
    at(value, path).as_str().unwrap()
}

/// The fixture as a host of `revision` would have published it, with `gone` sections removed.
fn older(raw: &Value, revision: u32, gone: &[&str]) -> Value {
    let mut copy = raw.clone();
    let fixture = copy.as_object_mut().unwrap();
    fixture.insert("contractRevision", json!(revision));
    for key in gone {
        fixture.remove(key);
    }
    copy
}

fn fixture() -> (Value, BotContractFixture) {
    let raw = contract();
    let parsed = parse_bot_contract_fixture(&raw).unwrap();
    (raw, parsed)
}

struct Schemas(serde_json::Value);

impl Schemas {
    fn load() -> Self {
        Self(
            serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json"))
                .expect("openapi.json"),
        )
    }

    fn validator(&self, name: &str) -> jsonschema::Validator {
        jsonschema::validator_for(&serde_json::json!({
            "$ref": format!("#/components/schemas/{name}"),
            "components": self.0["components"].clone(),
        }))
        .unwrap()
    }
}

fn valid(validator: &jsonschema::Validator, sample: &Value) -> bool {
    validator.is_valid(&serde_json::from_str(&aiden_json::to_string(sample)).unwrap())
}

#[track_caller]
fn accepts(validator: &jsonschema::Validator, sample: &Value, label: &str) {
    let sample: serde_json::Value = serde_json::from_str(&aiden_json::to_string(sample)).unwrap();
    let errors: Vec<String> = validator.iter_errors(&sample).map(|error| error.to_string()).collect();
    assert!(errors.is_empty(), "{label}: {errors:?}");
}

fn negotiable(token: &str) -> bool {
    NEGOTIABLE_CAPABILITIES.iter().any(|capability| capability.as_str() == token)
}

/// ts: failed-turn entries parse strictly, with and without a message to retry
#[test]
fn failed_turn_entries_parse_strictly_with_and_without_a_message_to_retry() {
    let raw = contract();
    let turns = list(&raw, "botSessionFailedTurns");
    let with_retry = parse_bot_session_entry(&turns[0]).unwrap();
    let without_retry = parse_bot_session_entry(&turns[1]).unwrap();
    assert_eq!(with_retry, turns[0]);
    assert_eq!(text(&with_retry, "type"), "failed_turn");
    assert_eq!(text(&with_retry, "retryText"), "Plan my week, please.");
    assert_eq!(without_retry, json!({ "type": "failed_turn", "id": "entry_16:failed" }));
    for invalid in [
        json!({ "type": "failed_turn", "id": "entry_1:failed", "retryText": "" }),
        json!({ "type": "failed_turn", "id": "entry_1:failed", "errorMessage": "provider down" }),
        json!({ "type": "failed_turn", "id": "entry 1" }),
    ] {
        assert!(parse_bot_session_entry(&invalid).is_err(), "{invalid:?}");
    }
}

/// ts: Bot sessions carry the waiting approval, and approval frames parse strictly
#[test]
fn bot_sessions_carry_the_waiting_approval_and_approval_frames_parse_strictly() {
    let raw = contract();
    let session = at(&raw, "botSession");
    let frames = list(&raw, "botSessionEvents");
    let events: Vec<Value> = frames.iter().map(|frame| parse_bot_session_event(frame).unwrap()).collect();
    assert_eq!(events, frames, "every fixture frame round-trips");
    let approvals: Vec<&Value> = events
        .iter()
        .filter(|event| text(event, "type") == "approval")
        .map(|event| at(event, "payload.approval"))
        .collect();
    assert_eq!(approvals.len(), 2);
    assert_eq!(at(approvals[0], "canAllow"), &json!(true));
    assert_eq!(approvals[1], &Value::Null, "a settled approval clears");

    let waiting = approvals[0];
    let parsed = parse_bot_session(&with(session, json!({ "approval": waiting.clone() }))).unwrap();
    assert_eq!(at(&parsed, "approval"), waiting);
    refuses(parse_bot_session(&without(session, "approval")), "approval is required");
    for invalid in [
        with(waiting, json!({ "scopes": ["once"] })),
        with(waiting, json!({ "canAllow": "yes" })),
        with(waiting, json!({ "waitId": "wait id" })),
        with(waiting, json!({ "summary": "" })),
    ] {
        assert!(parse_bot_session(&with(session, json!({ "approval": invalid }))).is_err());
    }
}

/// ts: the shared Bot avatar palette fixture is exactly the desktop colour table
#[test]
fn the_shared_bot_avatar_palette_fixture_is_exactly_the_desktop_colour_table() {
    let raw = contract();
    let mut colors = Object::new();
    for (name, hex) in BOT_AVATAR_COLOR_HEX {
        colors.insert(name, hex.into());
    }
    // iOS and Android test their palettes against this same fixture.
    assert_eq!(at(&raw, "botAvatarPalette"), &json!({ "face": BOT_AVATAR_FACE_HEX, "colors": Value::Object(colors) }));
    let names: Vec<&str> = BOT_AVATAR_COLOR_HEX.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, BOT_AVATAR_COLORS);
    for hex in std::iter::once(BOT_AVATAR_FACE_HEX).chain(BOT_AVATAR_COLOR_HEX.iter().map(|(_, hex)| *hex)) {
        let digits = hex.strip_prefix('#').unwrap();
        assert_eq!(digits.len(), 6);
        assert!(digits.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)), "{hex}");
    }
}

/// ts: Bot attachment references arrive in revision 33 and only where the host announces them
#[test]
fn bot_attachment_references_arrive_in_revision_33_and_only_where_the_host_announces_them() {
    let (raw, parsed) = fixture();
    assert!(parsed.bot_attachments.is_some());
    let send = at(&raw, "botAttachments.send.request");
    let request = parse_bot_message_request(send, true, true).unwrap();
    assert_eq!(at(&request, "attachmentIds"), at(send, "attachmentIds"));
    let only = parse_bot_message_request(at(&raw, "botAttachments.attachmentsOnly"), true, true).unwrap();
    assert_eq!(text(&only, "text"), "", "attachments make the words optional");
    refuses(parse_bot_message_request(send, true, false), "unsupported field attachmentIds");
    for sample in list(&raw, "botAttachments.rejectedSends") {
        assert!(parse_bot_message_request(sample, false, true).is_err(), "{sample:?}");
    }
    let older = older(&raw, 32, &["botAccessRequests", "botPlans", "botAllowed"]);
    refuses(parse_bot_contract_fixture(&older), "require contract revision 33");
}

/// ts: Bot activity frames carry only the §11 allow-list, and every privacy sample is refused
#[test]
fn bot_activity_frames_carry_only_the_allow_list_and_every_privacy_sample_is_refused() {
    let (raw, parsed) = fixture();
    assert!(parsed.bot_activity.is_some());
    let raw_session = at(&raw, "botActivity.session");
    let session = parse_bot_session(raw_session).unwrap();
    assert_eq!(&session, raw_session, "the activity session round-trips");
    let frames = list(&raw, "botActivity.events");
    let events: Vec<Value> = frames.iter().map(|frame| parse_bot_session_event(frame).unwrap()).collect();
    assert_eq!(events, frames, "every activity frame round-trips");
    let shown = std::iter::once(at(&session, "activity")).chain(
        events.iter().filter(|event| text(event, "type") == "activity").map(|event| at(event, "payload.activity")),
    );
    for activity in shown.filter_map(Value::as_object) {
        assert!(activity.keys().all(|key| ["phase", "app", "startedAt"].contains(&key.as_str())));
    }
    let rejected = list(&raw, "botActivityPrivacy.rejectedActivities");
    for sample in rejected {
        assert!(parse_bot_session_activity(sample).is_err(), "{sample:?}");
        let frame = with(&frames[0], json!({ "payload": { "activity": sample.clone() } }));
        assert!(parse_bot_session_event(&frame).is_err(), "{sample:?}");
    }
    // A few samples are pinned to their reason, so another failure can never pass for a refusal.
    for field in ["detail", "step", "query"] {
        let sample = rejected.iter().find(|sample| sample.get(field).is_some()).unwrap();
        refuses(parse_bot_session_activity(sample), &format!("unsupported field {field}"));
    }
    let queued = |queued: Value| parse_bot_session(&with(raw_session, json!({ "queued": queued })));
    for sample in list(&raw, "botActivityPrivacy.rejectedQueued") {
        assert!(queued(json!([sample.clone()])).is_err(), "{sample:?}");
    }
    let lists = list(&raw, "botActivityPrivacy.rejectedQueuedLists");
    assert_eq!(lists[0].as_array().unwrap().len(), 2);
    assert_eq!(lists[1].as_array().unwrap().len(), 21);
    refuses(queued(lists[0].clone()), "ids must be unique");
    refuses(queued(lists[1].clone()), "at most 20");
    refuses(queued(json!("not a list")), "must be an array");
    let repeated = |sample: &Value| text(sample, "unit").repeat(at(sample, "count").as_f64().unwrap() as usize);
    let queued_with = |text: &str| queued(json!([{ "submissionId": "18", "mode": "queue", "text": text }]));
    for sample in list(&raw, "botActivityPrivacy.textBounds.queuedText.rejected") {
        refuses(queued_with(&repeated(sample)), "characters");
    }
    for sample in list(&raw, "botActivityPrivacy.textBounds.queuedText.accepted") {
        assert_eq!(text(&queued_with(&repeated(sample)).unwrap(), "queued.0.text"), repeated(sample));
    }
    let app_with = |app: &str| {
        parse_bot_session_activity(&json!({ "phase": "app", "app": app, "startedAt": 1_760_450_000_000_i64 }))
    };
    for sample in list(&raw, "botActivityPrivacy.textBounds.app.rejected") {
        refuses(app_with(&repeated(sample)), "characters");
    }
    for sample in list(&raw, "botActivityPrivacy.textBounds.app.accepted") {
        assert_eq!(text(&app_with(&repeated(sample)).unwrap(), "app"), repeated(sample));
    }
    for sample in list(&raw, "botActivityPrivacy.rejectedChatActivity") {
        let detail = with(at(&raw, "botActivity.detail"), json!({ "chatActivity": sample.clone() }));
        assert!(parse_bot_detail(&detail).is_err(), "{sample:?}");
        assert!(parse_bot_identity_patch_request(&json!({ "chatActivity": sample.clone() }), true, false).is_err());
    }
}

/// ts: an optional Bot activity key sent as the literal null is refused, never read as absent
#[test]
fn an_optional_bot_activity_key_sent_as_the_literal_null_is_refused_never_read_as_absent() {
    let raw = contract();
    let samples = |name: &str| list(&raw, &format!("botActivityPrivacy.rejectedNullLiterals.{name}"));
    let (activities, sessions, events, entries) =
        (samples("activities"), samples("sessions"), samples("events"), samples("entries"));
    for (samples, key) in [(activities, "app"), (sessions, "queued"), (events, "payload.queued"), (entries, "label")] {
        assert_eq!(samples.len(), 1);
        assert_eq!(at(&samples[0], key), &Value::Null);
    }
    assert_eq!(text(&entries[0], "submissionId"), "17");
    refuses(parse_bot_session_activity(&activities[0]), "app must be");
    let without_app = without(&activities[0], "app");
    assert_eq!(
        parse_bot_session_activity(&without_app).unwrap(),
        without_app,
        "the same activity without the key is fine"
    );
    refuses(parse_bot_session(&sessions[0]), "queued messages must be an array");
    let absent = parse_bot_session(&without(&sessions[0], "queued")).unwrap();
    assert!(absent.get("queued").is_none(), "an absent list stays absent");
    refuses(parse_bot_session_event(&events[0]), "queued messages must be an array");
    refuses(parse_bot_session_entry(&entries[0]), "Only the person's message can carry a submissionId");
    let entry = parse_bot_session_entry(&without(&entries[0], "label")).unwrap();
    assert_eq!(text(&entry, "type"), "message");
    assert_eq!(text(&entry, "submissionId"), "17", "the same bubble without the key keeps its id");
}

/// ts: the person's own message carries its submissionId for bot:activity devices only, and every misuse is refused
#[test]
fn the_persons_own_message_carries_its_submission_id_for_bot_activity_devices_only_and_every_misuse_is_refused() {
    let raw = contract();
    let session = parse_bot_session(at(&raw, "botActivity.session")).unwrap();
    let sent = at(&session, "entries.0");
    assert_eq!((text(sent, "type"), text(sent, "role"), text(sent, "submissionId")), ("message", "user", "17"));
    // The queued message 18 was placed in the turn: its bubble now carries the same id.
    let raw_frame = at(&raw, "botActivity.entryEvent");
    let frame = parse_bot_session_event(raw_frame).unwrap();
    assert_eq!(&frame, raw_frame, "the entry frame round-trips");
    assert_eq!(text(&frame, "payload.entry.type"), "message");
    assert_eq!(text(&frame, "payload.entry.submissionId"), text(&raw, "botActivity.session.queued.0.submissionId"));

    // What a device without bot:activity is sent for the same session and frame: no new key anywhere.
    let legacy = parse_bot_session(at(&raw, "botActivityPrivacy.nonHolder.session")).unwrap();
    let legacy_frame = parse_bot_session_event(at(&raw, "botActivityPrivacy.nonHolder.entryEvent")).unwrap();
    for value in [&legacy, &legacy_frame] {
        assert!(!aiden_json::to_string(value).contains("submissionId"));
    }
    assert!(legacy.get("activity").is_none() && legacy.get("queued").is_none());
    let without_id = |entry: &Value| {
        let mut entry = entry.as_object().unwrap().clone();
        entry.remove("submissionId");
        Value::Object(entry)
    };
    let expected: Vec<Value> = list(&raw, "botActivity.session.entries").iter().map(without_id).collect();
    assert_eq!(list(&legacy, "entries"), expected, "the same messages, without their ids");
    assert_eq!(at(&legacy_frame, "seq"), at(raw_frame, "seq"), "the same seq");
    assert_eq!(
        at(&raw, "botActivityPrivacy.nonHolder.entryEvent.payload.entry"),
        &without_id(at(raw_frame, "payload.entry"))
    );

    let rejected = list(&raw, "botActivityPrivacy.rejectedSubmissionIdEntries");
    for sample in rejected {
        assert!(parse_bot_session_entry(sample).is_err(), "{sample:?}");
    }
    refuses(parse_bot_session_entry(&rejected[0]), "Only the person's message can carry a submissionId");
    assert_eq!(text(&rejected[1], "label"), "Morning brief", "a routine's input");
    refuses(parse_bot_session_entry(&rejected[1]), "Only the person's message can carry a submissionId");
    let routine = without(&rejected[1], "submissionId");
    assert_eq!(parse_bot_session_entry(&routine).unwrap(), routine, "the same routine bubble without an id is fine");
}

/// ts: whenBusy and chatActivity are refused unless the host wires bot-activity-v1
#[test]
fn when_busy_and_chat_activity_are_refused_unless_the_host_wires_bot_activity_v1() {
    let raw = contract();
    let send = at(&raw, "botActivity.send.request");
    refuses(parse_bot_message_request(send, false, false), "unsupported field whenBusy");
    assert_eq!(&parse_bot_message_request(send, true, false).unwrap(), send);
    assert_eq!(parse_bot_message_request(&json!({ "text": "Hi" }), true, false).unwrap(), json!({ "text": "Hi" }));
    assert!(parse_bot_message_request(&json!({ "text": "Hi", "whenBusy": "followUp" }), true, false).is_err());
    let patch = at(&raw, "botActivity.identityPatch.request");
    refuses(parse_bot_identity_patch_request(patch, false, false), "unsupported field chatActivity");
    assert_eq!(&parse_bot_identity_patch_request(patch, true, false).unwrap(), patch);
}

/// ts: the shared phase table is the one the Mac draws, and an unknown phase reads as Working
#[test]
fn the_shared_phase_table_is_the_one_the_mac_draws_and_an_unknown_phase_reads_as_working() {
    let raw = contract();
    let phases = list(&raw, "botActivity.phases");
    let keeps: Vec<&str> =
        list(&raw, "botActivity.thinkingKeeps").iter().map(|phase| phase.as_str().unwrap()).collect();
    assert_eq!(
        phases.iter().map(|phase| text(phase, "id")).collect::<Vec<_>>(),
        BOT_ACTIVITY_PHASES.map(|(id, _, _)| id)
    );
    for phase in phases {
        let id = text(phase, "id");
        let shown = bot_activity_display(id, "follows", None);
        assert_eq!((shown.phase, shown.word.as_str(), shown.mark), (id, text(phase, "word"), text(phase, "mark")));
        let kept = if keeps.contains(&id) { id } else { "thinking" };
        assert_eq!(bot_activity_display(id, "thinking", None).phase, kept);
    }
    let app = at(&raw, "botActivity.app");
    assert_eq!(bot_activity_display("app", "follows", Some(text(app, "app"))).word.as_str(), text(app, "word"));
    assert_eq!(bot_activity_display("teleporting", "follows", None), bot_activity_display("working", "follows", None));
    for row in list(&raw, "botActivity.elapsed") {
        let number = |key: &str| at(row, key).as_f64().unwrap() as i64;
        assert_eq!(
            bot_elapsed_label(number("startedAt"), number("now")).as_deref(),
            at(row, "label").as_str(),
            "{row:?}"
        );
    }
}

/// ts: hand-off frames and pause round-trip for holders, and a legacy device never sees a revision-37 word
#[test]
fn hand_off_frames_and_pause_round_trip_for_holders_and_a_legacy_device_never_sees_a_revision_37_word() {
    let (raw, parsed) = fixture();
    let section = parsed.bot_handoffs.unwrap();
    assert_eq!(section.capability, "bot:handoffs");
    assert_eq!(&section.session, at(&raw, "botHandoffs.session"), "the waiting session round-trips");
    assert_eq!(section.events, list(&raw, "botHandoffs.events"), "every holder frame round-trips");
    assert_eq!(section.legacy_events, list(&raw, "botHandoffs.legacy.events"), "every legacy frame round-trips");
    assert_eq!(&section.paused_summary, at(&raw, "botHandoffs.pausedSummary"));
    assert_eq!(&section.paused_detail, at(&raw, "botHandoffs.pausedDetail"));

    // The card opens and then settles; every route answers for the same wait.
    let cards: Vec<&Value> = section
        .events
        .iter()
        .filter(|event| text(event, "type") == "handoff")
        .map(|event| at(event, "payload.handoff"))
        .collect();
    assert_eq!(cards, [at(&section.session, "handoff"), &Value::Null]);
    let wait_id = text(&section.session, "handoff.waitId");
    assert_eq!(text(&section.answer_response, "waitId"), wait_id);
    assert_eq!(text(&section.open_on_mac_response, "waitId"), wait_id);
    assert_eq!(section.pause_response, json!({ "state": "paused", "interrupted": false }));
    assert_eq!(text(&section.unpause_response, "state"), "idle");

    // Both audiences read the same gapless sequence, so a resume cursor works the same way
    // whichever view a device holds.
    let seqs = |events: &[Value]| events.iter().map(|event| at(event, "seq").as_f64().unwrap()).collect::<Vec<_>>();
    assert_eq!(seqs(&section.legacy_events), seqs(&section.events));
    assert_eq!(seqs(&section.events), [41.0, 42.0, 43.0, 44.0]);
    // The answer is the person's own message, the same entry for both views.
    let answer_entry = |events: &[Value]| {
        events
            .iter()
            .find(|event| {
                text(event, "type") == "entry" && text(event, "payload.entry.id") == "entry_handoff:call_fixture_36"
            })
            .cloned()
            .expect("the answer entry")
    };
    assert_eq!(answer_entry(&section.legacy_events), answer_entry(&section.events));

    // A legacy device reads the hand-off as one assistant line and a pause as unavailable.
    let legacy = aiden_json::to_string(at(&raw, "botHandoffs.legacy"));
    for word in ["\"handoff\"", "\"paused\"", "bot_paused"] {
        assert!(!legacy.contains(word), "{word}");
    }
    let notice = list(&section.legacy_session, "entries").last().unwrap();
    assert_eq!((text(notice, "type"), text(notice, "role")), ("message", "assistant"));
    assert_eq!(text(notice, "id"), format!("handoff-notice:{wait_id}"));
    assert_eq!(text(&section.legacy_paused_session, "state"), "unavailable");
    assert_eq!(text(&section.legacy_paused_summary, "sessionState"), "unavailable");
    assert_eq!(section.paused_error.error.message, section.legacy_paused_error.error.message);
}

/// ts: hand-off, answer and paused-flag parsers refuse what a closed decoder would refuse
#[test]
fn hand_off_answer_and_paused_flag_parsers_refuse_what_a_closed_decoder_would_refuse() {
    let raw = contract();
    let card = at(&raw, "botHandoffs.session.handoff");
    assert_eq!(&parse_bot_handoff(card).unwrap(), card);
    let bare = with(&without(&without(card, "why"), "open"), json!({ "kind": "sign_in" }));
    assert_eq!(parse_bot_handoff(&bare).unwrap(), bare);
    let no_note = with(card, json!({ "takesNote": false }));
    assert_eq!(parse_bot_handoff(&no_note).unwrap(), no_note);
    let fixture_no_note = at(&raw, "botHandoffs.noNoteHandoff");
    assert_eq!(&parse_bot_handoff(fixture_no_note).unwrap(), fixture_no_note);
    for change in [
        json!({ "extra": true }),
        json!({ "takesNote": true }),
        json!({ "takesNote": "false" }),
        json!({ "takesNote": null }),
        json!({ "kind": "payment" }),
        json!({ "waitId": "wait id" }),
        json!({ "action": "   " }),
        json!({ "action": "x".repeat(161) }),
        json!({ "open": { "url": "http://bank.example.com/verify" } }),
        json!({ "open": { "url": "javascript:alert(1)" } }),
        json!({ "open": { "url": "https://bank.example.com", "target": "_blank" } }),
    ] {
        assert!(parse_bot_handoff(&with(card, change.clone())).is_err(), "{change:?}");
    }

    assert_eq!(
        parse_bot_handoff_answer_request(&json!({ "outcome": "skipped" })).unwrap(),
        ("skipped".to_owned(), None)
    );
    for invalid in [
        json!({ "outcome": "later" }),
        json!({ "outcome": "done", "note": "  " }),
        json!({ "outcome": "done", "note": "x".repeat(4_001) }),
        json!({ "outcome": "done", "waitId": at(card, "waitId").clone() }),
        json!({}),
    ] {
        assert!(parse_bot_handoff_answer_request(&invalid).is_err(), "{invalid:?}");
    }
    let receipt = json!({ "waitId": at(card, "waitId").clone(), "opened": "yes" });
    assert!(parse_bot_handoff_open_on_mac_receipt(&receipt).is_err());

    // `paused` and the `paused` session state always travel together; a summary sends the flag
    // only as true.
    let summary = at(&raw, "botHandoffs.pausedSummary");
    refuses(parse_bot_summary(&with(summary, json!({ "paused": false }))), "must be true");
    refuses(parse_bot_summary(&with(summary, json!({ "sessionState": "idle" }))), "agree");
    refuses(parse_bot_summary(&without(summary, "paused")), "agree");
    let detail = at(&raw, "botHandoffs.pausedDetail");
    let running = parse_bot_detail(&with(detail, json!({ "sessionState": "idle", "paused": false }))).unwrap();
    assert_eq!(at(&running, "paused"), &json!(false));
    refuses(parse_bot_detail(&with(detail, json!({ "paused": false }))), "agree");
    refuses(parse_bot_detail(&with(detail, json!({ "sessionState": "running" }))), "agree");

    // A session's hand-off is nullable and closed; a frame carries it wrapped.
    let extra = with(at(&raw, "botHandoffs.session"), json!({ "handoff": with(card, json!({ "extra": 1 })) }));
    assert!(parse_bot_session(&extra).is_err());
    let opened = at(&raw, "botHandoffs.events.0");
    assert!(parse_bot_session_event(&with(opened, json!({ "payload": card.clone() }))).is_err());
    let both = json!({ "payload": { "handoff": card.clone(), "approval": null } });
    assert!(parse_bot_session_event(&with(opened, both)).is_err());
}

const SINCE_REVISION_55: [&str; 3] = ["botAccessRequests", "botPlans", "botAllowed"];

/// ts: Bot hand-off fixtures require their own revision, and an older fixture parses without them
#[test]
fn bot_hand_off_fixtures_require_their_own_revision_and_an_older_fixture_parses_without_them() {
    let raw = contract();
    let mut old = older(&raw, BOT_HANDOFFS_CONTRACT_REVISION - 1, &SINCE_REVISION_55);
    for key in ["botImages", "botIssues"] {
        old.as_object_mut().unwrap().remove(key);
    }
    refuses(parse_bot_contract_fixture(&old), &format!("require contract revision {BOT_HANDOFFS_CONTRACT_REVISION}."));
    for key in ["botHandoffs", "spending"] {
        old.as_object_mut().unwrap().remove(key);
    }
    assert!(parse_bot_contract_fixture(&old).unwrap().bot_handoffs.is_none());

    // The fixture guards its own invariants: a legacy view may not leak a holder word.
    let mut leaky = raw.clone();
    set(&mut leaky, "botHandoffs.legacy", "pausedSummary", at(&raw, "botHandoffs.pausedSummary").clone());
    refuses(parse_bot_contract_fixture(&leaky), "must not carry paused");
    let mut leaky_snapshot = raw.clone();
    let settled = list(&raw, "botHandoffs.legacy.events")
        .iter()
        .position(|event| text(event, "type") == "snapshot")
        .expect("a legacy snapshot");
    let path = format!("botHandoffs.legacy.events.{settled}.payload.session");
    set(&mut leaky_snapshot, &path, "handoff", Value::Null);
    refuses(parse_bot_contract_fixture(&leaky_snapshot), "must not carry hand-off or paused");
    let mut wrong_code = raw.clone();
    set(&mut wrong_code, "botHandoffs.legacy.pausedError.error", "code", json!("bot_paused"));
    refuses(parse_bot_contract_fixture(&wrong_code), "operation_stale");
}

/// ts: spending fixtures need their own revision, parse strictly, and refuse with a code older phones know
#[test]
fn spending_fixtures_need_their_own_revision_parse_strictly_and_refuse_with_a_code_older_phones_know() {
    let (raw, parsed) = fixture();
    let section = parsed.spending.unwrap();
    assert_eq!(text(&section.chat, "spending.state"), "nearing");
    assert_eq!(at(&section.chat_allow_more, "spending.allowedUsd"), &json!(10));
    assert_eq!(at(&section.none, "spending"), &Value::Null);

    let mut old = older(&raw, SPENDING_LIMITS_CONTRACT_REVISION - 1, &SINCE_REVISION_55);
    refuses(
        parse_bot_contract_fixture(&old),
        &format!("require contract revision {SPENDING_LIMITS_CONTRACT_REVISION}."),
    );
    old.as_object_mut().unwrap().remove("spending");
    assert!(parse_bot_contract_fixture(&old).unwrap().spending.is_none());

    let status = at(&raw, "spending.bot");
    let bad = |change: Value| {
        parse_spending_summary(&with(status, json!({ "spending": with(at(status, "spending"), change) })))
    };
    assert_eq!(&parse_spending_summary(status).unwrap(), status);
    refuses(bad(json!({ "costUsd": 1 })), "unsupported field");
    assert!(bad(json!({ "state": "over" })).is_err());
    refuses(bad(json!({ "limitUsd": 0 })), "positive");
    assert!(bad(json!({ "spentUsd": -1 })).is_err());
    refuses(bad(json!({ "allowedUsd": 1 })), "below the limit");
    let mut unended = status.clone();
    at_mut(&mut unended, "spending").as_object_mut().unwrap().remove("periodEnd").unwrap();
    refuses(parse_spending_summary(&unended), "month");
    refuses(bad(json!({ "period": "chat" })), "month");

    let mut wrong_code = raw.clone();
    set(&mut wrong_code, "spending.refusal.error", "code", json!("spending_limit"));
    assert!(parse_bot_contract_fixture(&wrong_code).is_err());
}

/// ts: Bot hand-off OpenAPI schemas accept the shared fixture and refuse what the parsers refuse
#[test]
fn bot_hand_off_open_api_schemas_accept_the_shared_fixture_and_refuse_what_the_parsers_refuse() {
    let raw = contract();
    let schemas = Schemas::load();
    let section = at(&raw, "botHandoffs");
    // BotSession composes BotSessionState with allOf, which plain JSON Schema validators read as
    // closed, so the session's hand-off is checked on its own.
    for (name, path) in [
        ("BotHandoff", "session.handoff"),
        ("BotHandoff", "events.0.payload.handoff"),
        ("BotHandoffAnswerRequest", "answer.request"),
        ("BotHandoffAnswerReceipt", "answer.response"),
        ("BotHandoffOpenOnMacReceipt", "openOnMac.response"),
        ("BotSessionState", "pause.response"),
        ("BotSessionState", "unpause.response"),
        ("BotSummary", "pausedSummary"),
        ("BotSummary", "legacy.pausedSummary"),
        ("BotDetail", "pausedDetail"),
        ("ErrorEnvelope", "pausedError"),
        ("ErrorEnvelope", "legacy.pausedError"),
    ] {
        accepts(&schemas.validator(name), at(section, path), path);
    }
    let event = schemas.validator("BotSessionEvent");
    for frame in list(section, "events").iter().chain(list(section, "legacy.events")) {
        accepts(&event, frame, text(frame, "type"));
    }
    let answer = schemas.validator("BotHandoffAnswerRequest");
    assert!(!valid(&answer, &json!({ "outcome": "later" })));
    assert!(!valid(&answer, &json!({ "outcome": "done", "note": "" })));
    let summary = schemas.validator("BotSummary");
    assert!(!valid(&summary, &with(at(section, "pausedSummary"), json!({ "paused": false }))));
    let handoff = schemas.validator("BotHandoff");
    let card = at(section, "session.handoff");
    assert!(!valid(&handoff, &with(card, json!({ "extra": true }))));
    assert!(!valid(&handoff, &with(card, json!({ "open": { "url": "http://bank.example.com" } }))));
}

/// ts: Bot shared images need their own revision, and the schema and parser accept the fixture and refuse inline bytes
#[test]
fn bot_shared_images_need_their_own_revision_and_the_schema_and_parser_refuse_inline_bytes() {
    let (raw, parsed) = fixture();
    assert_eq!(parsed.bot_images.unwrap().capability, "bot:images");
    let mut old = older(&raw, BOT_IMAGES_CONTRACT_REVISION - 1, &SINCE_REVISION_55);
    refuses(parse_bot_contract_fixture(&old), &format!("require contract revision {BOT_IMAGES_CONTRACT_REVISION}."));
    for key in ["botImages", "spending"] {
        old.as_object_mut().unwrap().remove(key);
    }
    assert!(parse_bot_contract_fixture(&old).unwrap().bot_images.is_none());

    let schema = Schemas::load().validator("BotSessionEntry");
    let entry = at(&raw, "botImages.entry");
    accepts(&schema, entry, "entry");
    accepts(&schema, at(&raw, "botImages.legacyEntry"), "legacy entry");
    for change in
        [json!({ "data": "iVBORw0KGgo=" }), json!({ "mimeType": "image/gif" }), json!({ "size": 8 * 1024 * 1024 + 1 })]
    {
        let refused = with(entry, change);
        assert!(!valid(&schema, &refused), "{refused:?}");
        assert!(parse_bot_session_entry(&refused).is_err(), "{refused:?}");
    }
    let mut mismatched = raw.clone();
    set(&mut mismatched, "botImages", "imagePath", json!("/bots/bot_fixture_01/session/images/entry_other"));
    refuses(parse_bot_contract_fixture(&mismatched), "must name the entry");
}

/// ts: Bot issue fixtures round-trip, and every misuse is refused
#[test]
fn bot_issue_fixtures_round_trip_and_every_misuse_is_refused() {
    let (raw, parsed) = fixture();
    let section = parsed.bot_issues.unwrap();
    assert_eq!(section.capability, "bot:issues");
    let issues = list(&section.session, "issues");
    let resolved: Vec<bool> = issues.iter().map(|issue| at(issue, "resolved").as_bool().unwrap()).collect();
    assert_eq!(resolved, [false, false, false, true]);
    let (no_action, routine, stall) = (&issues[0], &issues[1], &issues[2]);
    assert!(list(no_action, "actions").is_empty());
    let kinds: Vec<&str> = list(routine, "actions").iter().map(|action| text(action, "kind")).collect();
    assert_eq!(kinds, ["open_chat", "resume_routine"]);
    assert_eq!(text(routine, "routineId"), "task_fixture_routine_01");
    assert_eq!(text(stall, "kind"), "run_stalled");
    assert_eq!(at(&section.summary, "issueCount"), &json!(2));
    let notification = at(&section.notification, "notifications.0");
    assert_eq!(text(notification, "kind"), "issue");
    assert!(notification.get("routineId").is_none());
    assert!(notification.get("status").is_none());
    assert_eq!(text(&section.act_response, "result"), "done");
    assert_eq!(text(&section.not_open, "result"), "not_open");
    assert!(section.events.iter().any(|event| text(event, "type") == "issues"));

    let mut extra_action = list(routine, "actions").to_vec();
    extra_action.push(json!({ "kind": "stop_run" }));
    for change in [
        json!({ "kind": "surprise" }),
        json!({ "id": "not an id" }),
        json!({ "title": "x".repeat(81) }),
        json!({ "body": "x".repeat(281) }),
        json!({ "actions": [{ "kind": "open_settings", "section": "model" }] }),
        json!({ "actions": [{ "kind": "resume_routine" }] }),
        json!({ "actions": [with(at(routine, "actions.1"), json!({ "routineId": "not an id" }))] }),
        json!({ "actions": extra_action }),
        json!({ "resolved": true }),
        json!({ "extra": true }),
    ] {
        assert!(parse_bot_issue(&with(routine, change.clone())).is_err(), "{change:?}");
    }
    refuses(parse_bot_issue_list(&json!([no_action.clone(), no_action.clone()])), "ids must be unique");
    let many: Vec<Value> =
        (0..=BOT_ISSUE_MAX).map(|index| with(no_action, json!({ "id": format!("issue_{index}") }))).collect();
    refuses(parse_bot_issue_list(&Value::Array(many)), "at most");

    // The act body names one action a phone may send, and never settings.
    let stop = json!({ "action": { "kind": "stop_run" } });
    assert_eq!(parse_bot_issue_act_request(&stop).unwrap(), stop);
    for bad in [
        json!({ "action": { "kind": "open_settings", "section": "providers" } }),
        json!({ "action": { "kind": "stop_run", "routineId": "routine_1" } }),
        json!({ "action": { "kind": "resume_routine" } }),
        json!({ "action": { "kind": "keep_waiting" }, "extra": true }),
        json!({}),
    ] {
        assert!(parse_bot_issue_act_request(&bad).is_err(), "{bad:?}");
    }
    refuses(parse_bot_issue_act_receipt(&json!({ "result": "later" })), "Bot issue act result");
    let not_open = parse_bot_issue_act_receipt(&json!({ "result": "not_open" })).unwrap();
    assert_eq!(text(&not_open, "result"), "not_open");

    // A session carries issues only for a holder; the parser accepts both shapes and refuses a
    // card that is not the current shape.
    let session = at(&raw, "botSession");
    let holder = with(session, json!({ "issues": issues.to_vec() }));
    assert_eq!(list(&parse_bot_session(&holder).unwrap(), "issues").len(), 4);
    assert!(parse_bot_session(session).unwrap().get("issues").is_none());
    let surprise = json!({ "issues": [with(routine, json!({ "kind": "surprise" }))] });
    refuses(parse_bot_session(&with(&holder, surprise)), "Bot issue kind");
}

/// ts: Bot issue OpenAPI schemas accept the shared fixture and refuse what the parsers refuse
#[test]
fn bot_issue_open_api_schemas_accept_the_shared_fixture_and_refuse_what_the_parsers_refuse() {
    let raw = contract();
    let schemas = Schemas::load();
    let section = at(&raw, "botIssues");
    let issue = schemas.validator("BotIssue");
    let request = schemas.validator("BotIssueActRequest");
    let receipt = schemas.validator("BotIssueActReceipt");
    let summary = schemas.validator("BotSummary");
    let notification = schemas.validator("BotRoutineNotificationList");
    for (validator, path) in [
        (&issue, "session.issues.0"),
        (&issue, "session.issues.3"),
        (&request, "act.request"),
        (&receipt, "act.response"),
        (&receipt, "notOpen"),
        (&summary, "summary"),
        (&notification, "notification"),
    ] {
        accepts(validator, at(section, path), path);
    }
    let event = schemas.validator("BotSessionEvent");
    for frame in list(section, "events") {
        accepts(&event, frame, text(frame, "type"));
    }
    let card = at(section, "session.issues.1");
    assert!(!valid(&issue, &with(card, json!({ "kind": "surprise" }))));
    let settings = json!({ "actions": [{ "kind": "open_settings", "section": "model" }] });
    assert!(!valid(&issue, &with(card, settings)));
    assert!(!valid(&issue, &with(card, json!({ "resolved": true }))));
    assert!(!valid(&request, &json!({ "action": { "kind": "open_settings", "section": "model" } })));
    assert!(!valid(&receipt, &json!({ "result": "later" })));
    assert!(!valid(&summary, &with(at(section, "summary"), json!({ "issueCount": 0 }))));
    let failed = with(at(section, "notification.notifications.0"), json!({ "status": "failed" }));
    assert!(
        !valid(&notification, &with(at(section, "notification"), json!({ "notifications": [failed] }))),
        "issue notifications cannot carry a routine status, matching the runtime parser"
    );
}

/// ts: Bot messaging fixtures use revision 54, strict switch shapes and bounded capability vocabulary
#[test]
fn bot_messaging_fixtures_use_revision_54_strict_switch_shapes_and_bounded_capability_vocabulary() {
    let (raw, parsed) = fixture();
    assert_eq!(BOT_MESSAGING_CONTRACT_REVISION, 54);
    assert_eq!(parsed.contract_revision, CONTRACT_REVISION);
    let raw_detail = at(&raw, "botMessagingDetail");
    let detail = parse_bot_detail(raw_detail).unwrap();
    assert_eq!(at(&detail, "botMessaging"), &json!({ "receive": true, "send": true }));
    assert_eq!(
        parse_bot_identity_patch_request(at(&raw, "botMessagingPatch"), false, true).unwrap(),
        json!({ "botMessaging": { "receive": false } })
    );
    assert!(!parse_bot_messaging_settings(at(&raw, "botMessagingSettings")).unwrap());
    let feed = parse_bot_routine_notification_list(&json!({
        "notifications": [at(&raw, "botMessageNotification").clone()],
        "now": "2026-11-03T12:00:00.000Z",
    }))
    .unwrap();
    assert_eq!(text(&feed, "notifications.0.kind"), "message");
    assert_eq!(Capability::BotMessaging.as_str(), "bot:messaging");
    assert!(negotiable("bot:messaging"));
    let unique: std::collections::HashSet<&str> = Capability::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(unique.len(), Capability::ALL.len());
    for switches in [
        json!({}),
        json!({ "receive": "false" }),
        json!({ "send": null }),
        json!({ "receive": true, "extra": false }),
        Value::Null,
    ] {
        let patch = json!({ "botMessaging": switches });
        assert!(parse_bot_identity_patch_request(&patch, false, true).is_err(), "{patch:?}");
    }
    assert!(parse_bot_identity_patch_request(&json!({ "botMessaging": { "send": false } }), false, false).is_err());
    assert!(parse_bot_detail(&with(raw_detail, json!({ "botMessaging": { "receive": true } }))).is_err());
}

/// ts: Bot messaging OpenAPI accepts fixtures and rejects malformed switch and notification payloads
#[test]
fn bot_messaging_open_api_accepts_fixtures_and_rejects_malformed_switch_and_notification_payloads() {
    let raw = contract();
    let schemas = Schemas::load();
    let patch = schemas.validator("BotIdentityPatch");
    let settings = schemas.validator("BotMessagingSettings");
    let feed = schemas.validator("BotRoutineNotificationList");
    let notification = at(&raw, "botMessageNotification");
    let feed_of = |item: Value| json!({ "notifications": [item], "now": "2026-11-03T12:00:00.000Z" });
    accepts(&schemas.validator("BotDetail"), at(&raw, "botMessagingDetail"), "detail");
    accepts(&patch, at(&raw, "botMessagingPatch"), "patch");
    accepts(&settings, at(&raw, "botMessagingSettings"), "settings");
    accepts(&feed, &feed_of(notification.clone()), "feed");
    for switches in
        [json!({}), json!({ "receive": "false" }), json!({ "send": null }), json!({ "receive": true, "extra": false })]
    {
        assert!(!valid(&patch, &json!({ "botMessaging": switches })));
    }
    for sample in [json!({}), json!({ "enabled": "false" }), json!({ "enabled": false, "extra": true })] {
        assert!(!valid(&settings, &sample), "{sample:?}");
    }
    for extra in [json!({ "routineId": "routine" }), json!({ "status": "succeeded" })] {
        assert!(!valid(&feed, &feed_of(with(notification, extra))));
    }
}

/// ts: revision 55 access fixtures and strict public DTOs reject private fields and invalid choices
#[test]
fn revision_55_access_fixtures_and_strict_public_dtos_reject_private_fields_and_invalid_choices() {
    let (raw, parsed) = fixture();
    let section = parsed.bot_access_requests.unwrap();
    let source = at(&raw, "botAccessRequests");
    for (value, path) in [
        (&section.folder, "folder"),
        (&section.whole_mac, "wholeMac"),
        (&section.session, "session"),
        (&section.answer_response, "answer.response"),
        (&section.issue, "issue"),
        (&section.legacy_session, "legacy.session"),
        (&section.legacy_settled_session, "legacy.settledSession"),
    ] {
        assert_eq!(value, at(source, path), "{path}");
    }
    assert_eq!(section.events, list(source, "events"));
    assert_eq!(section.legacy_events, list(source, "legacy.events"));
    assert_eq!(section.answer_request, text(source, "answer.request.choice"));
    assert_eq!(&aiden_json::to_value(&section.expired).unwrap(), at(source, "expired"));
    assert_eq!(text(&section.folder, "place"), "~/Documents/Reports");
    assert_eq!(at(&section.whole_mac, "choices"), &json!(["not_now", "once"]));
    let stalled = json!({ "kind": "run_stalled", "actions": [{ "kind": "dismiss_access" }] });
    assert!(parse_bot_issue(&with(&section.issue, stalled)).is_err());
    for receipt in [json!({ "answered": true }), json!({ "answered": true, "savedForFuture": true })] {
        assert_eq!(parse_bot_access_answer_receipt(&receipt).unwrap(), receipt);
    }
    for saved in [json!(false), Value::Null, json!("true"), json!(1)] {
        assert!(parse_bot_access_answer_receipt(&json!({ "answered": true, "savedForFuture": saved })).is_err());
    }
    for choice in ["once", "always", "not_now"] {
        assert_eq!(parse_bot_access_answer_request(&json!({ "choice": choice })).unwrap(), choice);
    }
    for sample in [json!({}), json!({ "choice": "all" }), json!({ "choice": "once", "folderPath": "/private" })] {
        assert!(parse_bot_access_answer_request(&sample).is_err(), "{sample:?}");
    }
    for sample in [json!({ "answered": false }), json!({ "answered": true, "waitId": "other" })] {
        assert!(parse_bot_access_answer_receipt(&sample).is_err(), "{sample:?}");
    }
    for change in [
        json!({ "authorization": {} }),
        json!({ "botId": "bot_fixture_01" }),
        json!({ "root": "/private" }),
        json!({ "toolCallId": "call" }),
        json!({ "label": "x".repeat(121) }),
        json!({ "why": "x".repeat(401) }),
        json!({ "place": "x".repeat(513) }),
        json!({ "why": " " }),
        json!({ "label": "Bad\u{0}" }),
        json!({ "place": "relative/path" }),
        json!({ "waitId": "bad_id" }),
        json!({ "choices": ["once", "always", "not_now"] }),
        json!({ "choices": ["not_now", "once", "once"] }),
    ] {
        assert!(parse_bot_access_request(&with(&section.folder, change.clone())).is_err(), "{change:?}");
    }
    let reordered = json!({ "choices": ["not_now", "always", "once"] });
    assert!(parse_bot_access_request(&with(&section.whole_mac, reordered)).is_err());
    assert!(parse_bot_access_request(&with(&section.whole_mac, json!({ "place": "~/Reports" }))).is_err());

    let mut old = older(&raw, 54, &["botPlans", "botAllowed"]);
    refuses(parse_bot_contract_fixture(&old), "require revision 55");
    old.as_object_mut().unwrap().remove("botAccessRequests");
    assert!(parse_bot_contract_fixture(&old).unwrap().bot_access_requests.is_none());

    let schemas = Schemas::load();
    let request = schemas.validator("BotAccessRequest");
    accepts(&request, &section.folder, "folder");
    accepts(&request, &section.whole_mac, "whole Mac");
    assert!(!valid(&request, &with(&section.folder, json!({ "authorization": {} }))));
    let receipt = schemas.validator("BotAccessAnswerReceipt");
    assert!(valid(&receipt, &json!({ "answered": true })));
    assert!(valid(&receipt, &json!({ "answered": true, "savedForFuture": true })));
    assert!(!valid(&receipt, &json!({ "answered": true, "savedForFuture": false })));
    assert!(!valid(&receipt, &json!({ "answered": true, "authorization": {} })));
}

/// ts: the access fixture refuses a holder field in a legacy snapshot or event
#[test]
fn the_access_fixture_refuses_a_holder_field_in_a_legacy_snapshot_or_event() {
    let raw = contract();
    let mut leaked = raw.clone();
    set(&mut leaked, "botAccessRequests.legacy.session", "accessRequest", Value::Null);
    refuses(parse_bot_contract_fixture(&leaked), "must not carry holder fields");
    let mut event_leak = raw.clone();
    set(&mut event_leak, "botAccessRequests.legacy", "events", at(&raw, "botAccessRequests.events").clone());
    refuses(parse_bot_contract_fixture(&event_leak), "must not carry access_request");
}

/// ts: revision 56 plans decode strictly, preserve absent versus null, and exclude private identities
#[test]
fn revision_56_plans_decode_strictly_preserve_absent_versus_null_and_exclude_private_identities() {
    let (raw, parsed) = fixture();
    let section = parsed.bot_plans.unwrap();
    let source = at(&raw, "botPlans");
    for (value, path) in [
        (&section.pending, "pending"),
        (&section.active, "active"),
        (&section.read_only_folder_plan, "readOnlyFolderPlan"),
        (&section.session, "session"),
        (&section.respond_response, "respond.response"),
        (&section.legacy_session, "legacy.session"),
    ] {
        assert_eq!(value, at(source, path), "{path}");
    }
    assert_eq!(section.events, list(source, "events"));
    assert_eq!(section.legacy_events, list(source, "legacy.events"));
    assert_eq!(section.respond_request, text(source, "respond.request.decision"));
    assert_eq!(&aiden_json::to_value(&section.expired).unwrap(), at(source, "expired"));
    assert_eq!(BOT_PLANS_CONTRACT_REVISION, 56);
    assert_eq!(CONTRACT_REVISION, 73);
    assert_eq!(text(&section.pending, "status"), "pending");
    assert_eq!(text(&section.active, "steps.0.status"), "done");
    for change in [
        json!({ "botId": "private" }),
        json!({ "revision": 1 }),
        json!({ "authorization": {} }),
        json!({ "requestIds": [] }),
        json!({ "title": "x".repeat(81) }),
        json!({ "why": "x".repeat(301) }),
        json!({ "from": null }),
        json!({ "expiresAt": null }),
        json!({ "title": "Bad\u{202e}" }),
        json!({ "steps": [{ "text": "x", "status": "unknown" }] }),
        json!({ "items": [{ "line": "x", "details": [], "used": 1 }] }),
        json!({ "items": [{ "line": "x", "details": [], "max": 26, "used": 0 }] }),
        json!({ "items": [{ "line": "x", "details": [], "used": 6, "max": 5 }] }),
        json!({ "items": [{ "id": "private", "line": "x", "details": [] }] }),
    ] {
        assert!(parse_bot_plan(&with(&section.pending, change.clone())).is_err(), "{change:?}");
    }
    for input in [json!({}), json!({ "decision": "allow" }), json!({ "decision": "approve", "planId": "private" })] {
        assert!(parse_bot_plan_respond_request(&input).is_err(), "{input:?}");
    }
    for decision in ["approve", "not_now", "stop"] {
        assert_eq!(parse_bot_plan_respond_request(&json!({ "decision": decision })).unwrap(), decision);
    }
    assert!(parse_bot_session(&section.legacy_session).unwrap().get("plan").is_none());
    let cleared = parse_bot_session(&with(&section.legacy_session, json!({ "plan": null }))).unwrap();
    assert_eq!(cleared.get("plan"), Some(&Value::Null));
    assert!(parse_bot_session_event(&with(&section.events[1], json!({ "payload": {} }))).is_err());
    let mut leaked = raw.clone();
    set(&mut leaked, "botPlans.legacy.session", "plan", Value::Null);
    assert!(parse_bot_contract_fixture(&leaked).is_err());
    let mut old = older(&raw, 55, &["botAllowed"]);
    refuses(parse_bot_contract_fixture(&old), "revision 56");
    old.as_object_mut().unwrap().remove("botPlans");
    assert!(parse_bot_contract_fixture(&old).unwrap().bot_plans.is_none());
}

/// ts: Bot plan OpenAPI validates canonical payloads and rejects unknown or missing members
#[test]
fn bot_plan_open_api_validates_canonical_payloads_and_rejects_unknown_or_missing_members() {
    let raw = contract();
    let schemas = Schemas::load();
    let card = schemas.validator("BotPlan");
    let pending = at(&raw, "botPlans.pending");
    accepts(&card, pending, "pending");
    accepts(&card, at(&raw, "botPlans.active"), "active");
    for change in [
        json!({ "planId": "bad_id" }),
        json!({ "revision": 1 }),
        json!({ "title": "" }),
        json!({ "steps": [] }),
        json!({ "items": [{ "line": "x", "details": [], "used": 0 }] }),
        json!({ "from": null }),
        json!({ "expiresAt": null }),
        json!({ "items": [{ "line": "x", "details": [], "used": 6, "max": 5 }] }),
    ] {
        assert!(!valid(&card, &with(pending, change.clone())), "{change:?}");
    }
    assert!(valid(&card, &with(pending, json!({ "title": "Read\ncarefully" }))));
    let request = schemas.validator("BotPlanRespondRequest");
    accepts(&request, at(&raw, "botPlans.respond.request"), "respond");
    assert!(!valid(&request, &json!({ "decision": "allow" })));
    assert!(!valid(&request, &json!({ "decision": "stop", "raw": true })));
    let receipt = schemas.validator("BotPlanRespondReceipt");
    accepts(&receipt, at(&raw, "botPlans.respond.response"), "receipt");
    assert!(!valid(&receipt, &json!({ "planId": "x", "status": "pending" })));
    let event = schemas.validator("BotSessionEvent");
    for frame in list(&raw, "botPlans.events") {
        accepts(&event, frame, text(frame, "type"));
    }
    let frame = at(&raw, "botPlans.events.1");
    assert!(!valid(&event, &with(frame, json!({ "payload": {} }))));
    assert!(!valid(&event, &with(frame, json!({ "payload": { "plan": null, "raw": true } }))));
}

/// ts: plan collection and string bounds reject oversize payloads without weakening legacy sessions
#[test]
fn plan_collection_and_string_bounds_reject_oversize_payloads_without_weakening_legacy_sessions() {
    let raw = contract();
    let plan = at(&raw, "botPlans.pending");
    let smile = |count: usize| "😀".repeat(count);
    let many = |count: usize, item: Value| Value::Array(vec![item; count]);
    for change in [
        json!({ "planId": "p".repeat(65) }),
        json!({ "title": " " }),
        json!({ "from": smile(121) }),
        json!({ "steps": many(11, json!({ "text": "x", "status": "pending" })) }),
        json!({ "steps": [{ "text": smile(201), "status": "pending" }] }),
        json!({ "items": many(9, json!({ "line": "x", "details": [] })) }),
        json!({ "items": [{ "line": smile(121), "details": [] }] }),
        json!({ "items": [{ "line": "x", "details": [smile(161)] }] }),
        json!({ "items": [{ "line": "x", "details": many(7, json!("x")) }] }),
        json!({ "items": [{ "line": "x", "details": [], "used": null, "max": null }] }),
        json!({ "items": [{ "line": "x", "details": [], "used": 0.5, "max": 1 }] }),
        json!({ "expiresAt": "tomorrow" }),
        json!({ "planId": "x/y" }),
    ] {
        assert!(parse_bot_plan(&with(plan, change.clone())).is_err(), "{change:?}");
    }
    let maximum = parse_bot_plan(&with(
        plan,
        json!({
            "title": smile(80),
            "why": smile(300),
            "from": smile(120),
            "steps": [{ "text": smile(200), "status": "done" }],
            "items": [{ "line": smile(120), "details": [smile(160)], "used": 25, "max": 25 }],
        }),
    ))
    .unwrap();
    assert_eq!(text(&maximum, "title").chars().count(), 80);
    assert_eq!(at(&maximum, "items.0.used"), &json!(25));
}

/// ts: canonical phone plan fixtures identify enforced folders, modes and temporary grant lifetime
#[test]
fn canonical_phone_plan_fixtures_identify_enforced_folders_modes_and_temporary_grant_lifetime() {
    let (_, parsed) = fixture();
    let plans = parsed.bot_plans.unwrap();
    let files = [
        json!({
            "line": "Files · change /Volumes/Backup/Family Photos for this plan",
            "details": ["/Volumes/Backup/Family Photos", "Read and change · allowed once, for this plan only"],
        }),
        json!({ "line": "Files · read ~/Documents/Tax Records", "details": ["~/Documents/Tax Records"] }),
    ];
    let mut shown = vec![&plans.pending, &plans.active, at(&plans.session, "plan")];
    for event in &plans.events {
        match text(event, "type") {
            "snapshot" => shown.push(at(event, "payload.session.plan")),
            "plan" if at(event, "payload.plan") != &Value::Null => shown.push(at(event, "payload.plan")),
            _ => {}
        }
    }
    for plan in shown {
        let items = list(plan, "items");
        assert_eq!(&items[2..], files);
        assert_eq!(items.iter().filter(|item| text(item, "line").ends_with(" for this plan")).count(), 1);
    }
    assert_eq!(
        at(&plans.read_only_folder_plan, "items"),
        &json!([{
            "line": "Files · read /Volumes/Archive/Tax Records for this plan",
            "details": ["/Volumes/Archive/Tax Records", "Read only · allowed once, for this plan only"],
        }])
    );
}

/// ts: revision 57 allowed fixture is strict and exposes only bounded public list and count vocabulary
#[test]
fn revision_57_allowed_fixture_is_strict_and_exposes_only_bounded_public_list_and_count_vocabulary() {
    let (raw, parsed) = fixture();
    let section = parsed.bot_allowed.unwrap();
    let source = at(&raw, "botAllowed");
    for (value, path) in [
        (&section.list, "list"),
        (&section.first_page, "paginated.firstPage"),
        (&section.next_page, "paginated.nextPage"),
        (&section.after_remove, "paginated.afterRemove"),
        (&section.after_remove_next_page, "paginated.afterRemoveNextPage"),
        (&section.remove_response, "remove.response"),
        (&section.approval, "approval"),
        (&section.legacy_approval, "legacyApproval"),
        (&section.access_request, "accessRequest"),
        (&section.legacy_access_request, "legacyAccessRequest"),
    ] {
        assert_eq!(value, at(source, path), "{path}");
    }
    assert_eq!(&aiden_json::to_value(&section.denied).unwrap(), at(source, "denied"));
    assert_eq!(BOT_ALLOWED_CONTRACT_REVISION, 57);
    assert_eq!(CONTRACT_REVISION, 73);
    let all: Vec<&Value> =
        list(&section.first_page, "entries").iter().chain(list(&section.next_page, "entries")).collect();
    assert_eq!(all.len(), 53);
    let of_kind = |kind: &str| all.iter().filter(|entry| text(entry, "kind") == kind).count();
    assert_eq!((of_kind("rule"), of_kind("folder")), (50, 3));
    let ids: std::collections::HashSet<&str> = all.iter().map(|entry| text(entry, "id")).collect();
    assert_eq!(ids.len(), 53);
    let first = at(&section.list, "entries.0");
    let third = at(&section.list, "entries.2");
    for extra in [
        json!({ "target": {} }),
        json!({ "botId": "private" }),
        json!({ "authorizationFingerprint": "private" }),
        json!({ "operationId": "private" }),
    ] {
        let entries = json!({ "entries": [with(first, extra.clone())] });
        assert!(parse_bot_allowed_list(&with(&section.list, entries)).is_err(), "{extra:?}");
    }
    for change in [
        json!({ "entries": vec![first.clone(); 51] }),
        json!({ "nextCursor": null }),
        json!({ "nextCursor": "" }),
        json!({ "entries": [with(first, json!({ "uses": -1 }))] }),
        json!({ "entries": [with(third, json!({ "uses": 0 }))] }),
        json!({ "entries": [with(first, json!({ "lastUsedAt": null }))] }),
        json!({ "entries": [with(first, json!({ "what": "😀".repeat(201) }))] }),
    ] {
        assert!(parse_bot_allowed_list(&with(&section.list, change)).is_err());
    }
    assert_eq!(at(&parse_bot_approval(&section.approval).unwrap(), "alwaysCount"), &json!(3));
    assert_eq!(at(&parse_bot_access_request(&section.access_request).unwrap(), "approvalCount"), &json!(3));
    for count in [Value::Null, json!(2), json!(21), json!(3.5), json!("3")] {
        let approval = with(&section.legacy_approval, json!({ "alwaysCount": count.clone() }));
        assert!(parse_bot_approval(&approval).is_err(), "{count:?}");
        let request = with(&section.legacy_access_request, json!({ "approvalCount": count.clone() }));
        assert!(parse_bot_access_request(&request).is_err(), "{count:?}");
    }
    assert!(parse_bot_approval(&with(&section.approval, json!({ "canAllow": false }))).is_err());
    let mut old = older(&raw, 56, &[]);
    refuses(parse_bot_contract_fixture(&old), "revision 57");
    old.as_object_mut().unwrap().remove("botAllowed");
    assert!(parse_bot_contract_fixture(&old).unwrap().bot_allowed.is_none());
}

/// ts: D allowed OpenAPI accepts public fixtures, counts and pages and refuses private or unsupported fields
#[test]
fn d_allowed_open_api_accepts_public_fixtures_counts_and_pages_and_refuses_private_or_unsupported_fields() {
    let raw = contract();
    let schemas = Schemas::load();
    let section = at(&raw, "botAllowed");
    let (page, approval, access) =
        (schemas.validator("BotAllowedList"), schemas.validator("BotApproval"), schemas.validator("BotAccessRequest"));
    for path in [
        "list",
        "paginated.firstPage",
        "paginated.nextPage",
        "paginated.afterRemove",
        "paginated.afterRemoveNextPage",
        "remove.response",
    ] {
        accepts(&page, at(section, path), path);
    }
    let source = at(section, "list");
    let private = with(at(source, "entries.0"), json!({ "target": {} }));
    assert!(!valid(&page, &with(source, json!({ "entries": [private] }))));
    assert!(!valid(&page, &with(source, json!({ "nextCursor": null }))));
    let unused = with(at(source, "entries.2"), json!({ "uses": 0 }));
    assert!(!valid(&page, &with(source, json!({ "entries": [unused] }))));
    accepts(&approval, at(section, "approval"), "approval");
    accepts(&approval, at(section, "legacyApproval"), "legacy approval");
    assert!(!valid(&approval, &with(at(section, "approval"), json!({ "canAllow": false }))));
    assert!(!valid(&approval, &with(at(section, "approval"), json!({ "alwaysCount": 2 }))));
    accepts(&access, at(section, "accessRequest"), "access request");
    accepts(&access, at(section, "legacyAccessRequest"), "legacy access request");
    assert!(!valid(&access, &with(at(section, "accessRequest"), json!({ "approvalCount": 21 }))));
    let choices = json!({ "choices": ["not_now", "once"] });
    assert!(!valid(&access, &with(at(section, "accessRequest"), choices)));
}

/// ts: revision 66 host feed Bot rows carry a one-line preview and refuse anything else
#[test]
fn revision_66_host_feed_bot_rows_carry_a_one_line_preview_and_refuse_anything_else() {
    let raw = contract();
    assert_eq!(BOT_FEED_PREVIEW_CONTRACT_REVISION, 66);
    let row = list(&raw, "hostFeedEvents")
        .iter()
        .find(|event| text(event, "type") == "bot.upsert")
        .map(|event| at(event, "payload"))
        .expect("the fixture sends a Bot row");
    let upsert = parse_host_feed_bot(row, "Host feed Bot").unwrap();
    assert!(at(&upsert, "preview").as_str().is_some());
    assert_eq!(at(&upsert, "needsYou"), &json!(true));
    assert_eq!(at(&upsert, "summarized"), &json!(true));

    let parse = |change: Value| parse_host_feed_bot(&with(row, change), "Host feed Bot");
    parse(json!({ "preview": "😀".repeat(140) })).expect("the limit counts characters, not UTF-16 units");
    assert!(parse(json!({ "preview": "x".repeat(141) })).is_err());
    assert!(parse(json!({ "preview": "" })).is_err());
    for preview in [" leading space", "two\nlines", "hidden\u{202E}override"] {
        refuses(parse(json!({ "preview": preview })), "one trimmed plain line");
    }
    parse(json!({ "preview": "family 👨\u{200D}👩\u{200D}👧" })).expect("emoji joiners stay");
    refuses(parse(json!({ "needsYou": false })), "needsYou");
    refuses(parse(json!({ "failed": "yes" })), "failed");
    refuses(parse(json!({ "summarized": false })), "summarized");
    assert!(parse(json!({ "lastReplyAt": "yesterday" })).is_err());
    refuses(parse(json!({ "issueCount": 2 })), "issueCount");
    refuses(parse(json!({ "secret": "x" })), "unsupported field");

    // The OpenAPI contract describes the same row.
    let schema = Schemas::load().validator("HostFeedBot");
    accepts(&schema, row, "feed row");
    assert!(!valid(&schema, &with(row, json!({ "preview": "x".repeat(141) }))));
    assert!(!valid(&schema, &with(row, json!({ "summarized": false }))));
}

/// ts: revision 67 session pages and queued withdraw receipts decode strictly and match the OpenAPI contract
#[test]
fn revision_67_session_pages_and_queued_withdraw_receipts_decode_strictly_and_match_the_open_api_contract() {
    assert_eq!(BOT_SESSION_PAGES_CONTRACT_REVISION, 67);
    assert_eq!(CONTRACT_REVISION, 73);
    let raw = contract();
    let entries = list(&raw, "botSession.entries")[..2].to_vec();
    let page = json!({
        "botId": at(&raw, "botSession.botId").clone(),
        "epoch": at(&raw, "botSession.epoch").clone(),
        "entries": entries.clone(),
        "hasOlder": true,
    });
    assert_eq!(parse_bot_session_entries_page(&page).unwrap(), page);
    refuses(parse_bot_session_entries_page(&with(&page, json!({ "seq": 3 }))), "unsupported field");
    let twice = json!({ "entries": [entries[0].clone(), entries[0].clone()] });
    refuses(parse_bot_session_entries_page(&with(&page, twice)), "unique");
    assert!(parse_bot_session_entries_page(&without(&page, "hasOlder")).is_err());
    let receipt = json!({ "submissionId": "42", "outcome": "started" });
    assert_eq!(parse_bot_queued_withdraw_receipt(&receipt).unwrap(), receipt);
    assert!(parse_bot_queued_withdraw_receipt(&with(&receipt, json!({ "outcome": "cancelled" }))).is_err());
    assert!(parse_bot_queued_withdraw_receipt(&with(&receipt, json!({ "submissionId": "a/b" }))).is_err());

    let schemas = Schemas::load();
    let page_schema = schemas.validator("BotSessionEntriesPage");
    accepts(&page_schema, &page, "page");
    assert!(!valid(&page_schema, &with(&page, json!({ "seq": 3 }))));
    let receipt_schema = schemas.validator("BotQueuedWithdrawReceipt");
    accepts(&receipt_schema, &receipt, "receipt");
    assert!(!valid(&receipt_schema, &with(&receipt, json!({ "outcome": "cancelled" }))));
    let paths = &schemas.0["paths"];
    assert_eq!(paths["/bots/{botId}/session/entries"]["get"]["operationId"], "getBotSessionEntries");
    assert_eq!(
        paths["/bots/{botId}/queued/{submissionId}/withdraw"]["post"]["operationId"],
        "withdrawBotQueuedMessage"
    );
}

/// ts: revision 68 Bot summaries carry needsYou only as true, and the opt-in is negotiable
#[test]
fn revision_68_bot_summaries_carry_needs_you_only_as_true_and_the_opt_in_is_negotiable() {
    assert_eq!(BOT_NEEDS_YOU_CONTRACT_REVISION, 68);
    assert_eq!(CONTRACT_REVISION, 73);
    assert!(negotiable("bot:needs-you"));
    let raw = contract();
    let bot = at(&raw, "botList.bots.0");
    assert!(parse_bot_summary(bot).unwrap().get("needsYou").is_none(), "absent unless the host says so");
    let needs = with(bot, json!({ "needsYou": true }));
    assert_eq!(at(&parse_bot_summary(&needs).unwrap(), "needsYou"), &json!(true));
    refuses(parse_bot_summary(&with(bot, json!({ "needsYou": false }))), "needsYou");
    refuses(parse_bot_summary(&with(bot, json!({ "needsYou": "yes" }))), "needsYou");

    let schemas = Schemas::load();
    let summary = schemas.validator("BotSummary");
    accepts(&summary, &needs, "needs you");
    assert!(!valid(&summary, &with(bot, json!({ "needsYou": false }))));
    accepts(&schemas.validator("DeviceCapabilitiesUpdateRequest"), &json!({ "accepts": ["bot:needs-you"] }), "opt-in");
}

fn openapi_document() -> Value {
    json_file("openapi.json")
}

fn keys(value: &Value) -> Vec<&str> {
    value.as_object().unwrap().keys().map(String::as_str).collect()
}

fn strings_json(values: &[&str]) -> Value {
    Value::Array(values.iter().map(|value| Value::from(*value)).collect())
}

fn capabilities_json(values: &[Capability]) -> Value {
    Value::Array(values.iter().map(|value| Value::from(value.as_str())).collect())
}

fn path_item<'a>(paths: &'a Value, route: &str) -> &'a Value {
    paths.get(route).unwrap_or_else(|| panic!("missing path {route}"))
}

fn operation<'a>(paths: &'a Value, route: &str, method: &str) -> &'a Value {
    path_item(paths, route).get(method).unwrap_or_else(|| panic!("missing {method} {route}"))
}

fn schema_named<'a>(document: &'a Value, name: &str) -> &'a Value {
    at(document, "components.schemas").get(name).unwrap_or_else(|| panic!("missing schema {name}"))
}

fn response_schema_ref<'a>(paths: &'a Value, route: &str, method: &str, status: &str) -> &'a str {
    let responses = operation(paths, route, method).get("responses").unwrap();
    let response = responses.get(status).unwrap_or_else(|| panic!("missing {method} {route} {status}"));
    let content = response.get("content").unwrap();
    content.get("application/json").unwrap().get("schema").unwrap().get("$ref").unwrap().as_str().unwrap()
}

fn request_schema_ref<'a>(paths: &'a Value, route: &str, method: &str) -> &'a str {
    let request_body = operation(paths, route, method).get("requestBody").unwrap();
    let content = request_body.get("content").unwrap();
    content.get("application/json").unwrap().get("schema").unwrap().get("$ref").unwrap().as_str().unwrap()
}

struct HostRecaps;

impl aiden_generation_core::recaps::StepRecaps for HostRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        aiden_composer_core::ask_user_question::parse_ask_user_question_recap(value).map(|recap| recap.to_value())
    }
    fn extraction(&self, value: &Value) -> Option<Value> {
        aiden_tools::web_extract::parse_web_extract_recap(value)
    }
}

/// ts: shared Aiden Remote v1 fixture is complete, ordered, and contains no unsafe wire keys
#[test]
fn shared_aiden_remote_v1_fixture_is_complete_ordered_and_contains_no_unsafe_wire_keys() {
    let raw = contract();
    let fixture: ContractFixture = parse_aiden_remote_contract_fixture(&raw).unwrap();
    assert_eq!(fixture.core.contract_revision as u32, CONTRACT_REVISION);
    let events_json =
        aiden_json::to_string(&Value::Array(fixture.core.events.iter().map(StreamEvent::to_value).collect()));
    assert!(
        events_json.contains(r#""producedFile":{"relativePath":"out/report.txt","operation":"written","bytes":12}"#),
        "{events_json}"
    );
    let fixture_timeline =
        fixture.core.events.iter().find(|event| event.event_type == aiden_remote_proto::EventType::Timeline);
    let timeline_payload =
        Value::Object(fixture_timeline.expect("the fixture carries a timeline event").payload.clone());
    let parsed_timeline = aiden_generation_core::timeline::parse_generation_timeline_value(
        at(&timeline_payload, "timeline"),
        None,
        None,
        &HostRecaps,
    )
    .expect("timeline parses");
    let steps = list(&parsed_timeline, "steps");
    let recap_step = steps
        .iter()
        .find(|step| text(step, "kind") == "tool" && step.get("questionnaire").is_some())
        .expect("the fixture timeline carries a questionnaire recap");
    assert_eq!(text(recap_step, "toolName"), "ask_user_question");
    assert_eq!(text(recap_step, "status"), "completed");
    let questionnaire = at(recap_step, "questionnaire");
    assert_eq!(text(questionnaire, "outcome"), "answered");
    let recap_items: Vec<(String, Vec<String>)> = list(questionnaire, "items")
        .iter()
        .map(|item| {
            (
                text(item, "kind").to_owned(),
                list(item, "answers").iter().map(|answer| answer.as_str().unwrap().to_owned()).collect(),
            )
        })
        .collect();
    assert_eq!(recap_items, vec![("option".to_owned(), vec!["Plain text".to_owned()]), ("skipped".to_owned(), vec![])]);
    let extract_step = steps
        .iter()
        .find(|step| text(step, "kind") == "tool" && step.get("extraction").is_some())
        .expect("the fixture timeline carries a web page extract recap");
    assert_eq!(text(extract_step, "toolName"), "web_fetch");
    let extraction = at(extract_step, "extraction");
    let fields: Vec<(&str, &str)> =
        list(extraction, "fields").iter().map(|field| (text(field, "name"), text(field, "status"))).collect();
    assert_eq!(fields, vec![("pro_monthly", "extracted"), ("team_yearly", "uncertain"), ("enterprise", "null")]);
    assert_eq!(fixture.protocol_version, PROTOCOL_VERSION);
    let pairing_capabilities: Vec<Capability> = Capability::ALL
        .iter()
        .copied()
        .filter(|capability| {
            !SIMULATOR_CAPABILITIES.contains(capability)
                && !MOBILE_SIMULATOR_CAPABILITIES.contains(capability)
                && !OPT_IN_CAPABILITIES.contains(capability)
        })
        .collect();
    let mobile_capabilities: Vec<Capability> =
        pairing_capabilities.into_iter().filter(|capability| !HOST_CAPABILITIES.contains(capability)).collect();
    assert_eq!(fixture.core.capabilities, mobile_capabilities);
    assert_eq!(fixture.core.server.server_capabilities.as_deref(), Some(mobile_capabilities.as_slice()));
    assert_eq!(fixture.core.server.capabilities, fixture.core.pairing_exchange.capabilities);
    assert_eq!(fixture.core.chat.bot_id.as_deref(), Some("bot_fixture_01"));
    assert!(fixture.core.server.features.iter().any(|feature| feature == "chat-run-input-v1"));
    assert!(fixture.core.server.features.iter().any(|feature| feature == "speech-request-gzip-v1"));
    assert_eq!(fixture.stream_input.request.mode.as_str(), "queue");
    assert_eq!(fixture.stream_input.request.text, "Also add a regression test.");
    assert_eq!(fixture.stream_input.response.status, "admitted");
    assert_eq!(fixture.stream_input.response.queue, Some(StreamInputQueue::FollowUp));
    assert!(fixture.stream_input.response.committed);
    assert_eq!(text(&fixture.speech_status, "selectedModelId"), "parakeet-v3");
    assert_eq!(text(&fixture.speech_transcription, "modelId"), "parakeet-v3");
    assert!(
        list(&fixture.bot.bot_capability_catalog, "fileScopes").iter().any(|scope| text(scope, "kind") == "full_mac"),
        "the fixture Bot catalog carries a full Mac file scope"
    );
    let fixture_event_types: std::collections::BTreeSet<&str> =
        fixture.core.events.iter().map(|event| event.event_type.as_str()).collect();
    let expected_event_types: std::collections::BTreeSet<&str> = aiden_remote_proto::EventType::ALL
        .iter()
        .map(|event_type| event_type.as_str())
        .filter(|event_type| !matches!(*event_type, "task_update" | "agents_update" | "app_controls_changed"))
        .collect();
    assert_eq!(fixture_event_types, expected_event_types);
    let progress_event_types: std::collections::BTreeSet<&str> =
        fixture.chat_progress_events.iter().map(|event| event.event_type.as_str()).collect();
    assert_eq!(
        progress_event_types,
        std::collections::BTreeSet::from(["task_update", "agents_update", "app_controls_changed"])
    );
    let serialized = aiden_json::to_string(&fixture.to_value().unwrap());
    assert!(!serialized.contains("/Users/"));
    assert!(!serialized.contains("BEGIN PRIVATE KEY"));
}

/// ts: OpenAPI freezes every planned route under authenticated Aiden v1 semantics
#[test]
fn openapi_freezes_every_planned_route_under_authenticated_aiden_v1_semantics() {
    let document = openapi_document();
    assert_eq!(text(&document, "openapi"), "3.1.0");
    assert_eq!(text(&document, "info.version"), "1.0.0");
    let paths = at(&document, "paths");
    let required_paths: Vec<&str> = vec![
        "/providers",
        "/health",
        "/pairing/manual-bootstrap",
        "/pairing/exchange",
        "/server",
        "/device/identity",
        "/device/capabilities",
        "/workspaces",
        "/workspaces/{workspaceId}",
        "/workspace-browser/roots",
        "/workspace-browser/children",
        "/workspace-browser/selections",
        "/chat-summaries",
        "/chats",
        "/chats/{chatId}",
        "/chats/{chatId}/read",
        "/chats/{chatId}/triage",
        "/chats/{chatId}/move",
        "/chats/{chatId}/worktree",
        "/chats/{chatId}/fork",
        "/chats/{chatId}/fork-summary/{action}",
        "/chats/{chatId}/tasks",
        "/chats/{chatId}/agents",
        "/chats/{chatId}/agents/{agentId}/interrupt",
        "/chats/{chatId}/agents/{agentId}/steer",
        "/chats/{chatId}/agents/{agentId}/retry",
        "/chats/{chatId}/agents/{agentId}/detach",
        "/chats/{chatId}/workflows/{workflowId}/resume",
        "/chats/{chatId}/agents/{agentId}/discard-worktree",
        "/chats/{chatId}/agents/{agentId}/questions/{questionId}/answer",
        "/chats/{chatId}/context",
        "/chats/{chatId}/skills",
        "/chats/{chatId}/progress/events",
        "/chats/{chatId}/turns",
        "/chats/{chatId}/attachments",
        "/chats/{chatId}/attachments/{attachmentId}",
        "/chats/{chatId}/attachments/{attachmentId}/content",
        "/chats/{chatId}/spending",
        "/chats/{chatId}/spending/allow-more",
        "/chats/{chatId}/jobs",
        "/chats/{chatId}/jobs/{jobId}/stop",
        "/chats/{chatId}/visuals/{visualId}/document",
        "/bots",
        "/bots/{botId}",
        "/bot-presets",
        "/bots/from-preset",
        "/bots/{botId}/session",
        "/bots/{botId}/session/entries",
        "/bots/{botId}/session/events",
        "/bots/{botId}/messages",
        "/bots/{botId}/attachments",
        "/bots/{botId}/attachments/{attachmentId}",
        "/bots/{botId}/resume",
        "/bots/{botId}/dismiss",
        "/bots/{botId}/queued/{submissionId}/withdraw",
        "/bots/{botId}/stop",
        "/bots/{botId}/questions/{waitId}/answer",
        "/bots/{botId}/handoffs/{waitId}/answer",
        "/bots/{botId}/handoffs/{waitId}/open-on-mac",
        "/bots/{botId}/spending",
        "/bots/{botId}/spending/allow-more",
        "/bots/{botId}/issues/{issueId}/act",
        "/bots/{botId}/pause",
        "/bots/{botId}/routines",
        "/bots/{botId}/routines/{routineId}",
        "/bots/{botId}/connection-requests",
        "/bots/{botId}/memory",
        "/bots/{botId}/memory/edits",
        "/bots/{botId}/routine-proposals/{proposalId}/respond",
        "/bots/{botId}/routine-suggestions",
        "/bots/routine-notifications",
        "/bot-conversations",
        "/bots/{botId}/chats",
        "/bot-capabilities",
        "/bots/{botId}/capabilities",
        "/bot-conversations/{chatId}/files",
        "/bot-conversations/{chatId}/files/{fileId}",
        "/bots/{botId}/avatar",
        "/bots/{botId}/avatar/{assetRevision}",
        "/streams/{streamId}",
        "/streams/{streamId}/events",
        "/streams/{streamId}/approval",
        "/streams/{streamId}/question",
        "/streams/{streamId}/cancel",
        "/streams/{streamId}/inputs",
        "/approvals/{approvalId}/respond",
        "/questions/{promptId}/respond",
        "/models",
        "/speech",
        "/speech/models/{modelId}/download",
        "/speech/models/{modelId}",
        "/speech/transcriptions",
        "/usage",
        "/workspaces/{workspaceId}/files",
        "/workspaces/{workspaceId}/files/{fileId}",
        "/workspaces/{workspaceId}/git/review",
        "/workspaces/{workspaceId}/git/diff",
        "/workspaces/{workspaceId}/git/branches",
        "/workspaces/{workspaceId}/git/checkout",
        "/workspaces/{workspaceId}/git/commit",
        "/workspaces/{workspaceId}/git/push-capability",
        "/workspaces/{workspaceId}/git/push",
        "/workspaces/{workspaceId}/git/compare",
        "/workspaces/{workspaceId}/git/comparison-diff",
        "/workspaces/{workspaceId}/git/worktrees",
        "/workspaces/{workspaceId}/git/managed-worktree",
        "/scheduled-tasks",
        "/scheduled-tasks/{taskId}",
        "/scheduled-tasks/{taskId}/pause",
        "/scheduled-tasks/{taskId}/resume",
        "/scheduled-tasks/{taskId}/run",
        "/scheduled-tasks/{taskId}/runs",
        "/scheduled-tasks/notifications",
        "/scheduled-tasks/preview",
        "/scheduled-tasks/scripts",
        "/scheduled-tasks/mcp-servers",
        "/memory/settings",
        "/scheduled-tasks/settings",
        "/simulators",
        "/simulators/open",
        "/simulators/shutdown",
        "/simulators/settings",
        "/simulators/action",
        "/simulators/hub/{hubPath}",
        "/read-aloud",
        "/chats/{chatId}/read-aloud",
        "/chats/{chatId}/read-aloud/stop",
        "/chats/{chatId}/read-aloud/audio/{jobId}/{segment}/{offset}",
        "/host/events",
        "/chats/{chatId}/messages",
        "/chats/{chatId}/runs/current/events",
        "/runs/{runId}/events",
        "/runs/{runId}/cancel",
        "/runs/{runId}/approvals/{approvalId}/respond",
        "/runs/{runId}/questions/{promptId}/respond",
        "/runs/{runId}/inputs",
        "/pairing/requests",
        "/pairing/requests/{requestId}/reveal",
        "/pairing/requests/{requestId}",
        "/chats/{chatId}/controls/{panelId}",
        "/bots/{botId}/session/images/{entryId}",
        "/chats/{chatId}/recordings/{recordingId}",
        "/bots/{botId}/open-work",
        "/bots/{botId}/open-work/{itemId}/evidence/{kind}",
        "/bots/{botId}/watches",
        "/bots/{botId}/watches/sources",
        "/bots/{botId}/watches/test",
        "/bots/{botId}/watches/{watchId}",
        "/bots/{botId}/watches/{watchId}/enabled",
        "/bots/{botId}/watches/{watchId}/run",
        "/bots/{botId}/routine-models/{routineId}",
        "/bots/{botId}/routine-models/{routineId}/catalog",
        "/bots/{botId}/routine-models/{routineId}/runs",
        "/bots/{botId}/routine-resume-status",
        "/bots/{botId}/routine-models",
        "/bots/{botId}/peers",
        "/bots/{botId}/peers/catalog",
        "/bots/{botId}/peer-exchanges",
        "/bots/{botId}/peer-exchanges/{exchangeId}",
        "/bots/{botId}/peer-exchanges/{exchangeId}/stop",
        "/bots/{botId}/peer-exchanges/{exchangeId}/evidence/{kind}",
        "/bots/messaging",
        "/bots/{botId}/allowed",
        "/bots/{botId}/allowed/{entryId}/remove",
        "/bots/{botId}/plans/{planId}/respond",
        "/bots/{botId}/access-requests/{waitId}/answer",
        "/approvals/mode",
        "/approvals/rules",
        "/approvals/rules/picker",
        "/approvals/rules/change",
        "/approvals/rules/remove",
        "/bots/{botId}/settings-changes/{changeId}/respond",
        "/bots/{botId}/skill-proposals/{proposalId}/respond",
        "/bots/{botId}/lessons/{lessonId}/respond",
        "/bots/{botId}/lessons/{lessonId}/remove",
        "/bots/{botId}/learning/{changeId}/undo",
        "/spending/bots",
        "/server/keep-awake",
        "/workspaces/{workspaceId}/artifacts",
        "/workspaces/{workspaceId}/artifacts/{artifactId}/document",
        "/live",
        "/live/sessions",
        "/live/sessions/{liveSessionId}",
        "/live/sessions/{liveSessionId}/events",
        "/live/sessions/{liveSessionId}/audio",
        "/live/sessions/{liveSessionId}/frames",
    ];
    assert_eq!(keys(paths), required_paths);
    assert_eq!(at(&document, "security"), &json!([{ "deviceBearer": [], "protocolVersion": [] }]));
    let security_schemes = at(&document, "components.securitySchemes");
    assert_eq!(
        at(security_schemes, "protocolVersion"),
        &json!({
            "type": "apiKey",
            "in": "header",
            "name": "Aiden-Protocol-Version",
            "description": "Must be exactly 1.",
        })
    );
    let schemas = at(&document, "components.schemas");
    let pairing_request_properties = at(schemas, "PairingExchangeRequest.properties");
    assert_eq!(
        at(pairing_request_properties, "deviceType.enum"),
        &json!(["iphone", "ipad", "android", "mac", "linux"])
    );
    assert_eq!(
        at(pairing_request_properties, "acceptsBotCapabilities"),
        &json!({
            "type": "boolean",
            "description": "Explicitly accepts the Bot capability vocabulary and the additive serverCapabilities projection. Bot grants are never issued when this field is absent or false.",
        })
    );
    assert_eq!(text(pairing_request_properties, "acceptsProgressCapabilities.type"), "boolean");
    let pairing_capabilities: Vec<Capability> = Capability::ALL
        .iter()
        .copied()
        .filter(|capability| {
            !SIMULATOR_CAPABILITIES.contains(capability)
                && !MOBILE_SIMULATOR_CAPABILITIES.contains(capability)
                && !OPT_IN_CAPABILITIES.contains(capability)
        })
        .collect();
    assert_eq!(
        at(schemas, "PairingExchangeResponse.properties.capabilities.items.enum"),
        &capabilities_json(&pairing_capabilities)
    );
    assert_eq!(
        at(schemas, "DeviceCapabilitiesUpdateRequest.properties.accepts.items.enum"),
        &capabilities_json(NEGOTIABLE_CAPABILITIES)
    );
    assert_eq!(at(schemas, "HostFeedEvent.properties.type.enum"), &strings_json(&HOST_FEED_EVENT_TYPES));
    assert_eq!(at(schemas, "RunEvent.properties.type.enum"), &strings_json(&RUN_EVENT_TYPES));
    assert_eq!(at(schemas, "RunState.enum"), &strings_json(&RUN_STATES));
    for route in [
        "/runs/{runId}/cancel",
        "/runs/{runId}/approvals/{approvalId}/respond",
        "/runs/{runId}/questions/{promptId}/respond",
        "/runs/{runId}/inputs",
    ] {
        let post = operation(paths, route, "post");
        assert_eq!(post.get("x-aiden-capability").and_then(Value::as_str), Some("runs:control"), "{route}");
        assert!(
            post.get("parameters").and_then(Value::as_array).is_some_and(|parameters| {
                parameters.iter().any(|parameter| {
                    parameter.get("$ref").and_then(Value::as_str) == Some("#/components/parameters/IdempotencyKey")
                })
            }),
            "{route} requires an Idempotency-Key"
        );
    }
    let server_schema = schema_named(&document, "Server");
    let server_properties = at(server_schema, "properties");
    assert_eq!(at(server_properties, "capabilities.items.enum"), &capabilities_json(Capability::ALL));
    assert_eq!(at(server_properties, "serverCapabilities.items.enum"), &capabilities_json(Capability::ALL));
    let server_required = at(server_schema, "required").as_array().unwrap();
    assert!(!server_required.iter().any(|value| value.as_str() == Some("serverCapabilities")));
    assert!(!server_required.iter().any(|value| value.as_str() == Some("deviceName")));
    let server_features = at(server_properties, "features");
    assert_eq!(at(server_features, "maxItems").as_f64(), Some(MAX_SERVER_FEATURES as f64));
    assert_eq!(at(server_features, "uniqueItems"), &Value::Bool(true));
    assert_eq!(
        at(server_features, "items"),
        &json!({
            "type": "string",
            "minLength": 1,
            "maxLength": MAX_SERVER_FEATURE_LENGTH,
            "pattern": "^[a-z0-9][a-z0-9-]{0,63}$",
        })
    );
    assert_eq!(
        at(server_properties, "deviceName"),
        &json!({
            "type": "string",
            "description": "Presentation-only label currently stored for the authenticated client device.",
            "minLength": 1,
            "maxLength": 80,
        })
    );
    assert_eq!(
        operation(paths, "/device/identity", "patch").get("x-aiden-capability").and_then(Value::as_str),
        Some("server:read")
    );
    assert_eq!(
        operation(paths, "/device/capabilities", "post").get("x-aiden-capability").and_then(Value::as_str),
        Some("server:read")
    );
    let tasks_get = operation(paths, "/chats/{chatId}/tasks", "get");
    assert_eq!(tasks_get.get("x-aiden-capability").and_then(Value::as_str), Some("chat:read"));
    assert_eq!(tasks_get.get("x-aiden-capabilities"), Some(&json!(["chat:read", "tasks:read"])));
    let agents_get = operation(paths, "/chats/{chatId}/agents", "get");
    assert_eq!(agents_get.get("x-aiden-capability").and_then(Value::as_str), Some("chat:read"));
    assert_eq!(agents_get.get("x-aiden-capabilities"), Some(&json!(["chat:read", "agents:read"])));
    let agent_interrupt_post = operation(paths, "/chats/{chatId}/agents/{agentId}/interrupt", "post");
    assert_eq!(agent_interrupt_post.get("x-aiden-capability").and_then(Value::as_str), Some("chat:write"));
    assert_eq!(agent_interrupt_post.get("x-aiden-capabilities"), Some(&json!(["chat:write", "agents:read"])));
    assert_eq!(agent_interrupt_post.get("x-aiden-archived-access").and_then(Value::as_str), Some("mutation_blocked"));
    let skills_get = operation(paths, "/chats/{chatId}/skills", "get");
    assert_eq!(skills_get.get("x-aiden-capability").and_then(Value::as_str), Some("chat:read"));
    assert_eq!(skills_get.get("x-aiden-capabilities"), Some(&json!(["chat:read", "skills:invoke"])));
    let progress_events_get = operation(paths, "/chats/{chatId}/progress/events", "get");
    assert_eq!(progress_events_get.get("x-aiden-capability").and_then(Value::as_str), Some("chat:read"));
    assert_eq!(at(schemas, "ChatTaskProgress.properties.availability.enum"), &json!(["ready", "unavailable"]));
    assert_eq!(at(schemas, "ChatAgentRoster.properties.agents.maxItems").as_f64(), Some(64.0));
    assert_eq!(
        at(schemas, "ChatAgentRoster.properties.previousTurns.maxItems").as_f64(),
        Some(CHAT_MAX_PREVIOUS_TURNS as f64)
    );
    assert_eq!(at(schemas, "ChatPreviousTurn.required"), &json!(["turnId", "startedAt"]));
    assert_eq!(at(schemas, "Chat.properties.botId.maxLength").as_f64(), Some(160.0));
    let provider_models = at(schemas, "Provider.properties.models");
    let model_properties = at(provider_models, "items.properties");
    assert_eq!(
        keys(model_properties),
        vec!["id", "label", "supportsImages", "thinkingLevels", "defaultThinkingLevel", "thinkingCanDisable", "hidden",]
    );
    assert_eq!(operation(paths, "/health", "get").get("security"), Some(&json!([])));
    assert_eq!(operation(paths, "/pairing/exchange", "post").get("security"), Some(&json!([])));
    assert_eq!(operation(paths, "/pairing/manual-bootstrap", "post").get("security"), Some(&json!([])));

    let methods = ["get", "post", "put", "patch", "delete"];
    let unauthenticated_routes: std::collections::HashSet<&str> = std::collections::HashSet::from([
        "/health",
        "/pairing/exchange",
        "/pairing/manual-bootstrap",
        "/pairing/requests",
        "/pairing/requests/{requestId}/reveal",
        "/pairing/requests/{requestId}",
    ]);
    for (route, path_value) in paths.as_object().unwrap() {
        let operations: Vec<(&str, &Value)> = path_value
            .as_object()
            .unwrap()
            .iter()
            .filter(|(method, _)| methods.contains(&method.as_str()))
            .map(|(method, value)| (method.as_str(), value))
            .collect();
        let public_operations: Vec<&Value> = operations
            .iter()
            .filter(|(_, operation_value)| operation_value.get("security") == Some(&json!([])))
            .map(|(_, operation_value)| *operation_value)
            .collect();
        let expected = if unauthenticated_routes.contains(route.as_str()) { operations.len() } else { 0 };
        assert_eq!(
            public_operations.len(),
            expected,
            "{route} must be either entirely public pairing/readiness or entirely authenticated"
        );
        if !unauthenticated_routes.contains(route.as_str()) {
            let inherited = path_value.get("parameters").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            assert!(
                inherited.iter().any(|parameter| {
                    parameter.get("$ref").and_then(Value::as_str) == Some("#/components/parameters/ProtocolVersion")
                }),
                "{route} must require the exact protocol-version header"
            );
            for (method, operation_value) in &operations {
                let capability = operation_value.get("x-aiden-capability").and_then(Value::as_str);
                assert!(
                    capability
                        .is_some_and(|capability| { Capability::ALL.iter().any(|known| known.as_str() == capability) }),
                    "{method} {route} must name a known capability"
                );
            }
        }
    }

    fn resolve_reference<'a>(document: &'a Value, reference: &str) -> &'a Value {
        assert!(reference.starts_with("#/"), "Only local OpenAPI references are allowed: {reference}");
        let mut current = document;
        for segment in reference[2..].split('/') {
            let key = segment.replace("~1", "/").replace("~0", "~");
            current = match current {
                Value::Object(object) => {
                    object.get(key.as_str()).unwrap_or_else(|| panic!("missing reference segment {key} in {reference}"))
                }
                Value::Array(array) => {
                    let index: usize = key.parse().unwrap_or_else(|_| panic!("bad reference index {key}"));
                    array.get(index).unwrap_or_else(|| panic!("missing reference index {key}"))
                }
                _ => panic!("cannot resolve {reference}"),
            };
        }
        current
    }
    fn inspect_references(document: &Value, value: &Value) {
        if let Some(array) = value.as_array() {
            for item in array {
                inspect_references(document, item);
            }
            return;
        }
        let Some(object) = value.as_object() else { return };
        for (key, child) in object {
            if key == "$ref" {
                let reference = child.as_str().expect("OpenAPI $ref must be a string");
                let _ = resolve_reference(document, reference);
            } else {
                inspect_references(document, child);
            }
        }
    }
    inspect_references(&document, &document);
}

/// ts: Bot OpenAPI freezes bounded DTOs, conjunctive grants, and privacy-safe routes
#[test]
fn bot_openapi_freezes_bounded_dtos_conjunctive_grants_and_privacy_safe_routes() {
    let document = openapi_document();
    let paths = at(&document, "paths");
    let parameters = at(&document, "components.parameters");

    let bot_id_query = parameters.get("BotIdQuery").unwrap();
    assert_eq!(text(bot_id_query, "name"), "botId");
    assert_eq!(text(bot_id_query, "in"), "query");
    assert_eq!(at(bot_id_query, "required"), &Value::Bool(false));
    assert_eq!(
        at(bot_id_query, "schema"),
        &json!({ "type": "string", "minLength": 1, "maxLength": 160, "pattern": "^[A-Za-z0-9._:-]+$" })
    );
    assert_eq!(
        operation(paths, "/bot-capabilities", "get").get("parameters"),
        Some(&json!([{ "$ref": "#/components/parameters/BotIdQuery" }]))
    );

    assert_eq!(
        at(&document, "x-aiden-json-response-emission"),
        &json!({
            "maximumUtf8Bytes": MAX_JSON_RESPONSE_BYTES,
            "overflowStatus": 413,
            "overflowErrorCode": "payload_too_large",
            "atomic": true,
        })
    );
    let private_response_fields = at(&document, "x-aiden-context-private-response-fields");
    assert_eq!(
        at(private_response_fields, "appliesTo"),
        &json!(["Chat", "ChatSummary", "Bot", "ChatTaskProgress", "ChatAgentRoster"])
    );
    assert_eq!(at(private_response_fields, "recursive"), &Value::Bool(true));
    assert_eq!(
        text(private_response_fields, "normalization"),
        "Remove hyphens, underscores, periods, and whitespace, then lowercase before comparison."
    );
    assert_eq!(at(private_response_fields, "allowedSchemaProperties"), &json!(["BotDetail.instructions"]));
    assert_eq!(
        at(private_response_fields, "chatSummaryOnlyForbiddenNormalizedNames"),
        &json!([
            "messages",
            "attachments",
            "htmlartifacts",
            "outcome",
            "timeline",
            "reasoning",
            "botid",
            "providerid",
            "modelid",
            "preview"
        ])
    );
    assert_eq!(
        at(private_response_fields, "forbiddenNormalizedNames"),
        &json!([
            "credential",
            "credentials",
            "secret",
            "secrets",
            "apikey",
            "token",
            "accesstoken",
            "refreshtoken",
            "header",
            "headers",
            "endpoint",
            "path",
            "prompt",
            "instructions",
            "openinggreeting",
            "argument",
            "arguments",
            "args",
            "toolargument",
            "toolarguments",
            "toolargs",
            "result",
            "results",
            "toolresult",
            "toolresults",
            "reasoning",
            "reasoningcontent",
            "authorization",
            "credentialdigest",
            "providerfingerprint",
            "mcpserverbindings",
            "folderpath",
            "repositorypath",
            "worktreepath",
            "worktreegitdir",
            "ownershiptoken",
            "worktreedevice",
            "worktreeinode",
            "createdfromhead",
            "canonicalpath",
            "absolutepath",
            "scriptpath",
            "managedhomepath",
            "managedworkspacepath",
            "workspacepath",
            "bothomepath",
            "systemprompt",
            "skillcontent",
            "skillcontents",
            "skillpath",
            "skillpaths",
            "providercredential",
            "mcpcredential",
            "connectioncredential",
            "authorizationheader",
            "providerheaders",
            "mcpheaders",
            "connectionheaders",
            "providerapikey",
            "mcpapikey",
            "connectionapikey",
            "credentialmaterial",
            "assetfilename",
            "avatarassetfilename",
            "temporaryasseturl",
            "temporaryurl",
            "environment",
            "stdout",
            "stderr"
        ])
    );

    let conjunctive_capabilities: Vec<(&str, Vec<&str>)> = vec![
        ("get /bots", vec!["bot:read"]),
        ("post /bots", vec!["bot:read", "bot:write"]),
        ("put /bots/messaging", vec!["bot:write", "bot:messaging"]),
        ("get /bots/{botId}", vec!["bot:read"]),
        ("patch /bots/{botId}", vec!["bot:read", "bot:write"]),
        ("delete /bots/{botId}", vec!["bot:read", "bot:write"]),
        ("get /bot-presets", vec!["bot:read"]),
        ("post /bots/from-preset", vec!["bot:read", "bot:write"]),
        ("get /bots/{botId}/session", vec!["bot:read", "chat:read"]),
        ("get /bots/{botId}/session/events", vec!["bot:read", "chat:read"]),
        ("post /bots/{botId}/messages", vec!["bot:read", "bot:write", "chat:write"]),
        ("post /bots/{botId}/resume", vec!["bot:read", "bot:write"]),
        ("post /bots/{botId}/dismiss", vec!["bot:read", "bot:write"]),
        ("post /bots/{botId}/stop", vec!["bot:read", "bot:write"]),
        ("post /bots/{botId}/questions/{waitId}/answer", vec!["bot:read", "bot:write"]),
        ("post /bots/{botId}/handoffs/{waitId}/answer", vec!["bot:read", "bot:write", "bot:handoffs"]),
        ("post /bots/{botId}/handoffs/{waitId}/open-on-mac", vec!["bot:read", "bot:write", "bot:handoffs"]),
        ("post /bots/{botId}/issues/{issueId}/act", vec!["bot:read", "bot:write", "bot:issues"]),
        ("post /bots/{botId}/pause", vec!["bot:read", "bot:write", "bot:handoffs"]),
        ("delete /bots/{botId}/pause", vec!["bot:read", "bot:write", "bot:handoffs"]),
        ("get /bots/{botId}/routines", vec!["bot:read"]),
        ("post /bots/{botId}/routines", vec!["bot:read", "bot:write"]),
        ("patch /bots/{botId}/routines/{routineId}", vec!["bot:read", "bot:write"]),
        ("delete /bots/{botId}/routines/{routineId}", vec!["bot:read", "bot:write"]),
        ("post /bots/{botId}/connection-requests", vec!["bot:read", "bot:write"]),
        ("get /bot-conversations", vec!["bot:read", "chat:read"]),
        ("post /bots/{botId}/chats", vec!["bot:read", "bot:write", "chat:write"]),
        ("get /bot-capabilities", vec!["bot:read"]),
        ("patch /bots/{botId}/capabilities", vec!["bot:read", "bot:write"]),
        ("get /bot-conversations/{chatId}/files", vec!["bot:read", "files:read"]),
        ("get /bot-conversations/{chatId}/files/{fileId}", vec!["bot:read", "files:read"]),
        ("put /bot-conversations/{chatId}/files/{fileId}", vec!["bot:read", "bot:write", "files:write"]),
        ("put /bots/{botId}/avatar", vec!["bot:read", "bot:write"]),
        ("delete /bots/{botId}/avatar", vec!["bot:read", "bot:write"]),
        ("get /bots/{botId}/avatar/{assetRevision}", vec!["bot:read"]),
    ];
    for (operation_key, expected) in &conjunctive_capabilities {
        let (method, route) = operation_key.split_once(' ').unwrap();
        let value = operation(paths, route, method);
        assert_eq!(value.get("x-aiden-capabilities"), Some(&strings_json(expected)), "{operation_key}");
        let primary = value.get("x-aiden-capability").and_then(Value::as_str).unwrap();
        assert!(expected.contains(&primary), "{operation_key}");
    }
    for (schema_name, index, field) in [
        ("PairingExchangeResponse", 0usize, "capabilities"),
        ("Server", 0, "capabilities"),
        ("Server", 1, "serverCapabilities"),
    ] {
        let conditions = schema_named(&document, schema_name).get("allOf").unwrap().as_array().unwrap();
        let condition = &conditions[index];
        let when_properties = at(condition, "if.properties");
        let then_properties = at(condition, "then.properties");
        assert_eq!(
            at(when_properties, &format!("{field}.contains.const")),
            &json!("bot:write"),
            "{schema_name} {field}"
        );
        assert_eq!(
            at(then_properties, &format!("{field}.contains.const")),
            &json!("bot:read"),
            "{schema_name} {field}"
        );
    }

    assert_eq!(
        at(parameters, "BotId.schema"),
        &json!({ "type": "string", "minLength": 1, "maxLength": 160, "pattern": "^[A-Za-z0-9._:-]+$" })
    );
    assert_eq!(
        at(parameters, "AssetRevision.schema"),
        &json!({ "type": "string", "minLength": 1, "maxLength": 128, "pattern": "^[A-Za-z0-9._:-]+$" })
    );

    for name in [
        "BotAvatarAsset",
        "BotAvatarView",
        "BotSummary",
        "BotSessionState",
        "BotSession",
        "BotMessageRequest",
        "BotMessageReceipt",
        "BotRoutine",
        "BotRoutineList",
        "BotRoutineCreateRequest",
        "BotRoutineUpdateRequest",
        "BotConnectionRequest",
        "BotConnectionRequestReceipt",
        "BotPresetList",
        "BotPresetCreateRequest",
        "BotPresetCreateResult",
        "BotList",
        "BotCapabilityOption",
        "BotFileScopeOption",
        "BotProviderModelOption",
        "BotProviderOption",
        "BotCapabilityCatalog",
        "BotCustomSelection",
        "BotDetail",
        "BotCreateRequest",
        "BotIdentityPatch",
        "BotConversationItem",
        "BotConversationPage",
        "BotAvatarUploadRequest",
        "BotHandoff",
        "BotHandoffAnswerRequest",
        "BotHandoffAnswerReceipt",
        "BotHandoffOpenOnMacReceipt",
    ] {
        let schema = schema_named(&document, name);
        let closed = schema.get("additionalProperties").or_else(|| schema.get("unevaluatedProperties"));
        assert_eq!(closed, Some(&Value::Bool(false)), "{name} must be closed");
    }
    for name in ["BotAccessView", "BotAccessUpdateRequest", "BotChatCreateRequest"] {
        let variants = schema_named(&document, name).get("oneOf").unwrap().as_array().unwrap();
        assert_eq!(variants.len(), 2, "{name}");
        for (index, variant) in variants.iter().enumerate() {
            assert_eq!(variant.get("additionalProperties"), Some(&Value::Bool(false)), "{name}[{index}]");
        }
    }
    let avatar_schema = schema_named(&document, "BotSemanticAvatar");
    assert_eq!(avatar_schema.get("required"), Some(&json!(["version", "shape", "color"])));
    assert_eq!(avatar_schema.get("additionalProperties"), Some(&Value::Bool(false)));
    let avatar_properties = at(avatar_schema, "properties");
    assert_eq!(at(avatar_properties, "color.enum"), &strings_json(&BOT_AVATAR_COLORS));
    assert_eq!(at(avatar_properties, "color.enum").as_array().unwrap().len(), 12);

    let bot_summary = schema_named(&document, "BotSummary");
    let bot_summary_properties = at(bot_summary, "properties");
    assert_eq!(
        bot_summary.get("required"),
        Some(&json!(["id", "name", "purpose", "avatar", "health", "createdAt", "updatedAt", "revision"]))
    );
    assert!(bot_summary_properties.get("instructions").is_none(), "Bot summaries must not expose instructions");
    assert_eq!(at(bot_summary_properties, "id.maxLength").as_f64(), Some(160.0));
    assert_eq!(at(bot_summary_properties, "purpose.maxLength").as_f64(), Some(280.0));
    assert_eq!(at(bot_summary, "x-aiden-updated-at-not-before-created-at"), &Value::Bool(true));
    assert_eq!(schema_named(&document, "BotHealth").get("enum"), Some(&json!(["ready", "degraded", "unavailable"])));
    for name in ["BotSummary", "BotDetail"] {
        assert!(
            schema_named(&document, name).get("properties").unwrap().get("archivedAt").is_none(),
            "{name} carries no archivedAt"
        );
    }
    let bot_list_properties = at(schema_named(&document, "BotList"), "properties");
    assert_eq!(at(bot_list_properties, "bots.maxItems").as_f64(), Some(256.0));
    assert_eq!(at(bot_list_properties, "maxBots.const").as_f64(), Some(256.0));

    let bot_detail = schema_named(&document, "BotDetail");
    let bot_detail_properties = at(bot_detail, "properties");
    assert_eq!(at(bot_detail, "x-aiden-updated-at-not-before-created-at"), &Value::Bool(true));
    assert_eq!(at(bot_detail_properties, "instructions.maxLength").as_f64(), Some(32_000.0));
    assert!(bot_detail_properties.get("openingGreeting").is_none());
    assert_eq!(at(bot_detail_properties, "access.$ref"), &json!("#/components/schemas/BotAccessView"));
    assert_eq!(at(bot_detail_properties, "modelSelection.required"), &json!(["providerId", "modelId"]));
    let create_request = schema_named(&document, "BotCreateRequest");
    assert_eq!(create_request.get("x-aiden-provider-model-must-be-currently-available"), Some(&Value::Bool(true)));
    assert_eq!(create_request.get("required"), Some(&json!(["name", "avatar"])));
    assert_eq!(
        keys(create_request.get("properties").unwrap()),
        vec!["name", "purpose", "openingGreeting", "instructions", "avatar", "access"]
    );
    assert_eq!(at(create_request, "properties.access.$ref"), &json!("#/components/schemas/BotAccessUpdateRequest"));
    let identity_patch = schema_named(&document, "BotIdentityPatch");
    assert_eq!(at(identity_patch, "minProperties").as_f64(), Some(1.0));
    assert_eq!(
        keys(identity_patch.get("properties").unwrap()),
        vec!["name", "purpose", "openingGreeting", "instructions", "avatar", "chatActivity", "botMessaging"]
    );

    let conversation_page_properties = at(schema_named(&document, "BotConversationPage"), "properties");
    assert_eq!(at(conversation_page_properties, "conversations.maxItems").as_f64(), Some(50.0));
    let conversation_item = schema_named(&document, "BotConversationItem");
    let conversation_properties = at(conversation_item, "properties");
    assert_eq!(at(conversation_item, "x-aiden-updated-at-not-before-created-at"), &Value::Bool(true));
    assert_eq!(at(conversation_properties, "preview.maxLength").as_f64(), Some(500.0));
    assert_eq!(
        at(conversation_properties, "activityState.enum"),
        &json!(["idle", "queued", "running", "waiting_for_approval", "reconciling"])
    );
    let approval_condition = conversation_item.get("allOf").unwrap().as_array().unwrap()[0].clone();
    let approval_condition_properties = at(&approval_condition, "if.properties");
    let approval_consequence_properties = at(&approval_condition, "then.properties");
    assert_eq!(at(approval_condition_properties, "canRespondToApproval.const"), &Value::Bool(true));
    assert_eq!(at(approval_consequence_properties, "activityState.const"), &json!("waiting_for_approval"));
    let conversation_parameters =
        operation(paths, "/bot-conversations", "get").get("parameters").unwrap().as_array().unwrap();
    let query_parameter = |name: &str| {
        conversation_parameters
            .iter()
            .find(|parameter| parameter.get("name").and_then(Value::as_str) == Some(name))
            .unwrap_or_else(|| panic!("missing {name} parameter"))
    };
    assert_eq!(at(query_parameter("query"), "schema.maxLength").as_f64(), Some(200.0));
    assert_eq!(at(query_parameter("botId"), "schema.maxLength").as_f64(), Some(160.0));
    assert_eq!(
        at(query_parameter("limit"), "schema"),
        &json!({ "type": "integer", "minimum": 1, "maximum": 50, "default": 30 })
    );

    let catalog_properties = at(schema_named(&document, "BotCapabilityCatalog"), "properties");
    assert_eq!(
        keys(&Value::Object(catalog_properties.as_object().unwrap().clone())),
        vec![
            "revision",
            "providers",
            "fileScopes",
            "shellAvailable",
            "connections",
            "skillsEnabled",
            "skills",
            "otherCapabilities",
        ]
    );
    assert_eq!(at(catalog_properties, "providers.maxItems").as_f64(), Some(64.0));
    assert_eq!(at(catalog_properties, "providers.x-aiden-max-total-models").as_f64(), Some(512.0));
    assert_eq!(at(catalog_properties, "connections.maxItems").as_f64(), Some(128.0));
    assert_eq!(at(catalog_properties, "skills.maxItems").as_f64(), Some(256.0));
    assert_eq!(at(catalog_properties, "skillsEnabled.type"), &json!("boolean"));
    assert_eq!(at(catalog_properties, "skillsEnabled.default"), &Value::Bool(true));
    let custom_selection = schema_named(&document, "BotCustomSelection");
    assert_eq!(
        custom_selection.get("required"),
        Some(&json!([
            "providerId",
            "modelId",
            "fileScopeIds",
            "shellEnabled",
            "connectionIds",
            "skillIds",
            "otherCapabilityIds"
        ]))
    );
    let custom_properties = custom_selection.get("properties").unwrap();
    for field in ["fileScopeIds", "connectionIds", "skillIds", "otherCapabilityIds"] {
        assert_eq!(at(custom_properties, &format!("{field}.items.pattern")), &json!("^[A-Za-z0-9._:-]+$"), "{field}");
    }
    for name in ["BotCapabilityOption", "BotFileScopeOption"] {
        assert_eq!(at(schema_named(&document, name), "properties.id.pattern"), &json!("^[A-Za-z0-9._:-]+$"), "{name}");
    }
    let bot_access_variants = schema_named(&document, "BotAccessView").get("oneOf").unwrap().as_array().unwrap();
    let full_access = &bot_access_variants[0];
    let custom_access = &bot_access_variants[1];
    assert_eq!(at(full_access, "properties.accessMode.const"), &json!("full"));
    assert!(full_access.get("properties").unwrap().get("custom").is_none());
    assert_eq!(at(custom_access, "properties.accessMode.const"), &json!("custom"));
    assert!(
        custom_access.get("required").unwrap().as_array().unwrap().iter().any(|value| value.as_str() == Some("custom"))
    );
    let bot_update_variants =
        schema_named(&document, "BotAccessUpdateRequest").get("oneOf").unwrap().as_array().unwrap();
    assert_eq!(
        bot_update_variants[0].get("required"),
        Some(&json!(["accessMode", "catalogRevision", "confirmedForeground"]))
    );
    assert_eq!(
        bot_update_variants[0].get("dependentRequired"),
        Some(&json!({ "providerId": ["modelId"], "modelId": ["providerId"] }))
    );
    assert_eq!(bot_update_variants[1].get("required"), Some(&json!(["accessMode", "catalogRevision", "custom"])));
    let bot_chat_create = schema_named(&document, "BotChatCreateRequest");
    let bot_chat_create_variants = bot_chat_create.get("oneOf").unwrap().as_array().unwrap();
    assert_eq!(bot_chat_create.get("x-aiden-provider-model-must-be-currently-available"), Some(&Value::Bool(true)));
    assert_eq!(at(&bot_chat_create_variants[0], "maxProperties").as_f64(), Some(0.0));
    assert_eq!(bot_chat_create_variants[1].get("required"), Some(&json!(["providerId", "modelId"])));
    let avatar_asset_properties = at(schema_named(&document, "BotAvatarAsset"), "properties");
    assert_eq!(at(avatar_asset_properties, "mimeType.const"), &json!("image/png"));
    assert_eq!(at(avatar_asset_properties, "width.const").as_f64(), Some(512.0));
    assert_eq!(at(avatar_asset_properties, "height.const").as_f64(), Some(512.0));
    assert_eq!(at(avatar_asset_properties, "byteSize.maximum").as_f64(), Some(4_194_304.0));
    let avatar_upload_properties = at(schema_named(&document, "BotAvatarUploadRequest"), "properties");
    assert_eq!(at(avatar_upload_properties, "data.maxLength").as_f64(), Some(5_592_408.0));
    let avatar_content =
        operation(paths, "/bots/{botId}/avatar/{assetRevision}", "get").get("responses").unwrap().get("200").unwrap();
    let avatar_headers = avatar_content.get("headers").unwrap();
    assert_eq!(keys(avatar_content.get("content").unwrap()), vec!["image/png"]);
    assert_eq!(at(avatar_headers, "Cache-Control.schema.const"), &json!("no-store"));
    assert_eq!(at(avatar_headers, "X-Content-Type-Options.schema.const"), &json!("nosniff"));

    let chat_schema = schema_named(&document, "Chat");
    let chat_properties = chat_schema.get("properties").unwrap();
    for field in ["id", "workspaceId", "revision"] {
        assert_eq!(at(chat_properties, &format!("{field}.maxLength")).as_f64(), Some(128.0), "Chat {field}");
    }
    assert_eq!(at(chat_properties, "title.maxLength").as_f64(), Some(1_024.0));
    assert_eq!(at(chat_properties, "providerId.maxLength").as_f64(), Some(256.0));
    assert_eq!(at(chat_properties, "modelId.maxLength").as_f64(), Some(512.0));
    assert_eq!(at(chat_properties, "messages.maxItems").as_f64(), Some(MAX_CHAT_MESSAGES as f64));
    assert_eq!(
        chat_schema.get("x-aiden-max-json-response-bytes").and_then(Value::as_f64),
        Some(MAX_JSON_RESPONSE_BYTES as f64)
    );
    assert_eq!(chat_schema.get("x-aiden-updated-at-not-before-created-at"), Some(&Value::Bool(true)));
    assert_eq!(
        chat_schema.get("dependentRequired"),
        Some(&json!({
            "providerId": ["modelId"],
            "modelId": ["providerId"],
            "thinkingLevel": ["modelId"],
        }))
    );
    let bot_chat_create_response = schema_named(&document, "BotChatCreateResponse");
    let parts = bot_chat_create_response.get("allOf").unwrap().as_array().unwrap();
    assert_eq!(parts[0].get("$ref"), Some(&json!("#/components/schemas/Chat")));
    assert_eq!(parts[1].get("required"), Some(&json!(["botId"])));
    assert_eq!(
        operation(paths, "/bots", "post").get("x-aiden-provider-model-must-be-currently-available"),
        Some(&Value::Bool(true))
    );
    let bot_chats_post = operation(paths, "/bots/{botId}/chats", "post");
    assert_eq!(bot_chats_post.get("x-aiden-provider-model-must-be-currently-available"), Some(&Value::Bool(true)));
    assert_eq!(bot_chats_post.get("x-aiden-canonical-chat-per-bot"), Some(&Value::Bool(true)));
    assert_eq!(bot_chats_post.get("x-aiden-provider-model-required-only-when-creating"), Some(&Value::Bool(true)));
    let message_properties = at(schema_named(&document, "Message"), "properties");
    assert_eq!(at(message_properties, "id.minLength").as_f64(), Some(1.0));
    assert_eq!(at(message_properties, "id.maxLength").as_f64(), Some(128.0));

    for (route, method, schema) in [
        ("/bots", "post", "BotCreateRequest"),
        ("/bots/{botId}", "patch", "BotIdentityPatch"),
        ("/bots/{botId}/chats", "post", "BotChatCreateRequest"),
        ("/bots/{botId}/capabilities", "patch", "BotAccessUpdateRequest"),
        ("/bots/{botId}/avatar", "put", "BotAvatarUploadRequest"),
    ] {
        assert_eq!(request_schema_ref(paths, route, method), format!("#/components/schemas/{schema}"));
    }
    for (route, method, status, schema) in [
        ("/bots", "get", "200", "BotList"),
        ("/bots", "post", "201", "BotDetail"),
        ("/bots/{botId}", "get", "200", "BotDetail"),
        ("/bots/{botId}", "patch", "200", "BotDetail"),
        ("/bot-conversations", "get", "200", "BotConversationPage"),
        ("/bots/{botId}/chats", "post", "201", "BotChatCreateResponse"),
        ("/bot-capabilities", "get", "200", "BotCapabilityCatalog"),
        ("/bots/{botId}/capabilities", "patch", "200", "BotAccessView"),
        ("/bot-conversations/{chatId}/files", "get", "200", "FileIndex"),
        ("/bot-conversations/{chatId}/files/{fileId}", "get", "200", "FileDocument"),
        ("/bot-conversations/{chatId}/files/{fileId}", "put", "200", "FileDocument"),
        ("/bots/{botId}/avatar", "put", "200", "BotAvatarAsset"),
        ("/bots/{botId}/avatar", "delete", "200", "BotDetail"),
        ("/bot-presets", "get", "200", "BotPresetList"),
        ("/bots/from-preset", "post", "201", "BotPresetCreateResult"),
        ("/bots/{botId}/session", "get", "200", "BotSession"),
        ("/bots/{botId}/session/entries", "get", "200", "BotSessionEntriesPage"),
        ("/bots/{botId}/messages", "post", "200", "BotMessageReceipt"),
        ("/bots/{botId}/attachments", "post", "201", "AttachmentReference"),
        ("/bots/{botId}/resume", "post", "200", "BotSessionState"),
        ("/bots/{botId}/dismiss", "post", "200", "BotSessionState"),
        ("/bots/{botId}/queued/{submissionId}/withdraw", "post", "200", "BotQueuedWithdrawReceipt"),
        ("/bots/{botId}/stop", "post", "200", "BotSessionState"),
        ("/bots/{botId}/questions/{waitId}/answer", "post", "200", "BotQuestionAnswerReceipt"),
        ("/bots/{botId}/handoffs/{waitId}/answer", "post", "200", "BotHandoffAnswerReceipt"),
        ("/bots/{botId}/handoffs/{waitId}/open-on-mac", "post", "200", "BotHandoffOpenOnMacReceipt"),
        ("/bots/{botId}/issues/{issueId}/act", "post", "200", "BotIssueActReceipt"),
        ("/bots/{botId}/pause", "post", "200", "BotSessionState"),
        ("/bots/{botId}/pause", "delete", "200", "BotSessionState"),
        ("/chats/{chatId}/spending", "get", "200", "SpendingStatus"),
        ("/chats/{chatId}/spending/allow-more", "post", "200", "SpendingStatus"),
        ("/chats/{chatId}/jobs", "get", "200", "BackgroundJobs"),
        ("/chats/{chatId}/jobs/{jobId}/stop", "post", "200", "BackgroundJobs"),
        ("/bots/{botId}/spending", "get", "200", "SpendingStatus"),
        ("/bots/{botId}/spending/allow-more", "post", "200", "SpendingStatus"),
        ("/bots/{botId}/routines", "get", "200", "BotRoutineList"),
        ("/bots/{botId}/routines", "post", "201", "BotRoutine"),
        ("/bots/{botId}/routines/{routineId}", "patch", "200", "BotRoutine"),
        ("/bots/{botId}/connection-requests", "post", "200", "BotConnectionRequestReceipt"),
        ("/bots/{botId}/memory", "get", "200", "BotMemory"),
        ("/bots/{botId}/memory/edits", "post", "200", "BotMemoryEditResponse"),
        ("/bots/{botId}/routine-proposals/{proposalId}/respond", "post", "200", "BotRoutineProposalRespondResult"),
        ("/bots/{botId}/routine-suggestions", "get", "200", "BotRoutineSuggestionList"),
        ("/bots/routine-notifications", "get", "200", "BotRoutineNotificationList"),
    ] {
        assert_eq!(response_schema_ref(paths, route, method, status), format!("#/components/schemas/{schema}"));
    }
    for (route, method, archived_access) in [
        ("/bots/{botId}", "get", "readable"),
        ("/bot-conversations", "get", "readable"),
        ("/bot-conversations/{chatId}/files/{fileId}", "get", "readable"),
        ("/bots/{botId}/avatar/{assetRevision}", "get", "readable"),
        ("/bots/{botId}", "patch", "mutation_blocked"),
        ("/bots/{botId}/chats", "post", "mutation_blocked"),
        ("/bots/{botId}/capabilities", "patch", "mutation_blocked"),
        ("/bot-conversations/{chatId}/files/{fileId}", "put", "mutation_blocked"),
        ("/bots/{botId}/avatar", "put", "mutation_blocked"),
    ] {
        assert_eq!(
            operation(paths, route, method).get("x-aiden-archived-access").and_then(Value::as_str),
            Some(archived_access),
            "{method} {route}"
        );
    }
}

/// ts: mobile simulator fixtures pin the phone viewer's listing, input and MJPEG shapes from revision 26
#[test]
fn mobile_simulator_fixtures_pin_the_phone_viewers_listing_input_and_mjpeg_shapes_from_revision_26() {
    let raw = contract();
    let fixture = parse_aiden_remote_contract_fixture(&raw).unwrap();
    let section = fixture.sections.mobile_simulators.clone().expect("the fixture carries mobile simulators");
    assert_eq!(text(&section, "capability"), "simulators:mobile");
    let devices = list(&section, "listing.devices");
    let listed: Vec<(&str, &str)> =
        devices.iter().map(|device| (text(device, "id"), text(device, "platform"))).collect();
    assert_eq!(
        listed,
        vec![
            ("5A0C1F3E-0000-4000-8000-000000000001", "ios"),
            ("5A0C1F3E-0000-4000-8000-000000000002", "ios"),
            ("emulator-5554", "android"),
            ("Pixel_9_API_35", "android"),
        ]
    );
    // The second sample frame contains the boundary bytes, so only Content-Length frames it.
    let second = aiden_remote_proto::fixture::decode_base64(text(&section, "mjpeg.framesBase64.1"));
    assert!(second.windows(b"\r\n--frame".len()).any(|window| window == b"\r\n--frame"));

    let mutate = |change: &dyn Fn(&mut Value)| -> Result<ContractFixture, ProtoError> {
        let mut copy = raw.clone();
        change(&mut copy);
        parse_aiden_remote_contract_fixture(&copy)
    };
    refuses(
        mutate(&|copy| {
            at_mut(copy, "mobileSimulators.listing.devices.2").as_object_mut().unwrap().remove("platform");
        }),
        "missing platform",
    );
    // The fixture admits exactly the ids the desktop lists: a leading dot or a path separator never parses.
    for id in [".hidden", "../hub/admin", "a b", &"x".repeat(129)] {
        let id = id.to_owned();
        refuses(
            mutate(&move |copy| {
                at_mut(copy, "mobileSimulators.listing.devices.3")
                    .as_object_mut()
                    .unwrap()
                    .insert("id", id.clone().into());
            }),
            "device 3 id is invalid",
        );
    }
    refuses(
        mutate(&|copy| {
            at_mut(copy, "mobileSimulators.listing")
                .as_object_mut()
                .unwrap()
                .insert("chatDeviceIds", json!(["NOT-LISTED"]));
        }),
        "chatDeviceIds must name listed devices",
    );
    refuses(
        mutate(&|copy| {
            at_mut(copy, "mobileSimulators.sharingOff").as_object_mut().unwrap().insert(
                "devices",
                json!([{
                    "id": "A",
                    "name": "iPhone",
                    "platform": "ios",
                    "version": "26.0",
                    "booted": true,
                    "kind": "iphone",
                }]),
            );
        }),
        "no devices while sharing is off",
    );
    refuses(
        mutate(&|copy| {
            // A phone never sends the Duo hinge command or keyboard keys through this contract.
            at_mut(copy, "mobileSimulators.inputMessages.0").as_object_mut().unwrap().insert("tag", json!(0x10));
        }),
        "tag phones never send",
    );
    refuses(
        mutate(&|copy| {
            at_mut(copy, "mobileSimulators.refusal").as_object_mut().unwrap().insert(
                "error",
                json!({
                    "code": "not_found",
                    "message": "x",
                    "requestId": "request_fixture_sim_01",
                    "retryable": false,
                }),
            );
        }),
        "must be capability_denied",
    );
    refuses(
        mutate(&|copy| {
            let object = copy.as_object_mut().unwrap();
            object.remove("phoneRunEvents");
            object.remove("chatFork");
            object.insert("contractRevision", 25.into());
            at_mut(copy, "hostHealth").as_object_mut().unwrap().insert("contractRevision", 25.into());
        }),
        "require contract revision 26",
    );
}

/// ts: revision 60 marks only user messages Aiden Live sent by voice, and clients drop values they do not know
#[test]
fn revision_60_marks_only_user_messages_aiden_live_sent_by_voice_and_clients_drop_values_they_do_not_know() {
    assert_eq!(VOICE_INPUT_CONTRACT_REVISION, 60);
    let raw = contract();
    let fixture = parse_aiden_remote_contract_fixture(&raw).unwrap();
    let voice = fixture.sections.voice_input.clone().expect("the fixture carries voice input");
    let messages = list(&voice, "chat.messages");
    let input_source = |id: &str| {
        messages
            .iter()
            .find(|message| text(message, "id") == id)
            .and_then(|message| message.get("inputSource"))
            .and_then(Value::as_str)
    };
    assert_eq!(input_source("message_fixture_voice_user"), Some("voice"));
    assert_eq!(input_source("message_fixture_voice_assistant"), None, "assistant replies never carry the label");
    assert_eq!(input_source("message_fixture_voice_unknown"), None, "an unknown source reads as typed");

    // A fixture that claims a different marked set than the parser yields is refused.
    let mut wrong = raw.clone();
    at_mut(&mut wrong, "voiceInput")
        .as_object_mut()
        .unwrap()
        .insert("voiceMessageIds", json!(["message_fixture_voice_user", "message_fixture_voice_assistant"]));
    refuses(parse_aiden_remote_contract_fixture(&wrong), "marks different messages");
    let mut older = raw.clone();
    for key in [
        "continueInNewChat",
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 59.into());
    at_mut(&mut older, "hostHealth").as_object_mut().unwrap().insert("contractRevision", 59.into());
    refuses(parse_aiden_remote_contract_fixture(&older), "revision 60");

    let schemas = Schemas::load();
    let message = schemas.validator("Message");
    let voice_user = at(&raw, "voiceInput.chat.messages.0").clone();
    accepts(&message, &voice_user, "voice user");
    accepts(&message, &without(&voice_user, "inputSource"), "typed user");
    assert!(
        !valid(&message, &with(&voice_user, json!({ "inputSource": "dictation" }))),
        "hosts send only the voice marker"
    );
}

/// ts: revision 71 adds host, Bot recency and memory text, keep-awake, spend by Bot and workspace artifacts, strictly
#[test]
fn revision_71_adds_host_bot_recency_and_memory_text_keep_awake_spend_by_bot_and_workspace_artifacts_strictly() {
    let raw = contract();
    let revision = PHONE_DIRECTION_CONTRACT_REVISION;
    assert_eq!(revision, 71);
    assert!(CONTRACT_REVISION > revision, "Live voice (72) follows the phone direction batch");
    let parsed = parse_aiden_remote_contract_fixture(&raw).unwrap();
    assert_eq!(parsed.core.server.host, Some(ServerHost { platform: "darwin".into(), kind: "desktop".into() }));
    let section = parsed.sections.phone_direction.clone().expect("the fixture carries phone direction");
    assert_eq!(text(&section, "botSummary.lastTurnEnd"), "failed");
    assert_eq!(text(&section, "memoryUpdate.text"), text(&raw, "phoneDirection.memoryUpdate.text"));
    let bot_row = list(&section, "botSpending.bots")
        .iter()
        .find(|row| text(row, "botId") == "bot_fixture_02")
        .expect("a Bot with no limit still lists its spend");
    assert_eq!(bot_row.get("limitUsd"), Some(&Value::Null));
    assert_eq!(
        parse_device_capabilities_update_request(&json!({ "accepts": ["bot:last-active", "bot:memory-text"] }))
            .unwrap(),
        vec!["bot:last-active", "bot:memory-text"]
    );
    for capability in ["bot:last-active", "bot:memory-text"] {
        assert!(negotiable(capability), "{capability}");
    }

    // The host names only the operating systems a phone can act on; anything else is "other".
    assert_eq!(
        aiden_remote_server_host("win32", "server"),
        ServerHost { platform: "other".into(), kind: "server".into() }
    );
    refuses(parse_aiden_remote_server_host(&json!({ "platform": "windows", "kind": "desktop" })), "platform");
    assert!(
        parse_aiden_remote_server_host(&json!({ "platform": "linux", "kind": "desktop", "arch": "arm64" })).is_err()
    );

    let bot = at(&raw, "phoneDirection.botSummary").clone();
    refuses(parse_bot_summary(&with(&bot, json!({ "lastActiveAt": 1_700_000_000_000_i64 }))), "lastActiveAt");
    refuses(parse_bot_summary(&with(&bot, json!({ "lastTurnEnd": "completed" }))), "lastTurnEnd");
    let memory = at(&raw, "phoneDirection.memoryUpdate").clone();
    refuses(
        parse_bot_session_entry(&with(&memory, json!({ "text": "x".repeat(BOT_MEMORY_TEXT_MAX_CHARS + 1) }))),
        "text",
    );
    refuses(parse_bot_session_entry(&with(&memory, json!({ "text": "" }))), "text");
    let legacy_memory = without(&memory, "text");
    assert!(parse_bot_session_entry(&legacy_memory).unwrap().get("text").is_none());

    let awake = at(&raw, "phoneDirection.keepAwakeUnsupported").clone();
    refuses(parse_keep_awake_status(&with(&awake, json!({ "enabled": true }))), "unsupported");
    refuses(parse_keep_awake_status(&with(&awake, json!({ "active": false }))), "supported host");
    assert!(parse_keep_awake_status(&with(at(&raw, "phoneDirection.keepAwake"), json!({ "holding": true }))).is_err());

    let spending = at(&raw, "phoneDirection.botSpending").clone();
    let row = list(&spending, "bots")[0].clone();
    let with_row = |patch: Value| -> Value {
        let mut row_object = row.as_object().unwrap().clone();
        for (key, value) in patch.as_object().unwrap() {
            row_object.insert(key.as_str(), value.clone());
        }
        let mut copy = spending.as_object().unwrap().clone();
        copy.insert("bots", Value::Array(vec![Value::Object(row_object)]));
        Value::Object(copy)
    };
    refuses(parse_bot_spending_list(&with_row(json!({ "spentUsd": 0 }))), "no spend");
    refuses(parse_bot_spending_list(&with_row(json!({ "spentUsd": -1 }))), "spentUsd");
    refuses(parse_bot_spending_list(&with_row(json!({ "periodEnd": at(&row, "periodStart").clone() }))), "end after");
    let mut twice = spending.as_object().unwrap().clone();
    twice.insert("bots", Value::Array(vec![row.clone(), row.clone()]));
    refuses(parse_bot_spending_list(&Value::Object(twice)), "twice");
    let mut limit_less = spending.as_object().unwrap().clone();
    limit_less.insert("bots", Value::Array(vec![without(&row, "limitUsd")]));
    refuses(parse_bot_spending_list(&Value::Object(limit_less)), "limitUsd");
    assert_eq!(parse_bot_spending_list(&json!({ "bots": [] })).unwrap(), json!({ "bots": [] }));

    let artifacts = at(&raw, "phoneDirection.workspaceArtifacts").clone();
    let artifact = list(&artifacts, "artifacts")[0].clone();
    assert!(
        parse_workspace_artifact_list(
            &json!({ "artifacts": [with(&artifact, json!({ "path": "/Users/someone/page.json" }))] })
        )
        .is_err(),
        "never a path"
    );
    refuses(
        parse_workspace_artifact_list(&json!({ "artifacts": [with(&artifact, json!({ "id": "../page" }))] })),
        "id",
    );
    refuses(parse_workspace_artifact_list(&with(&artifacts, json!({ "truncated": false }))), "truncated");
    refuses(parse_workspace_artifact_list(&json!({ "artifacts": [artifact.clone(), artifact.clone()] })), "twice");
    let many: Vec<Value> = (0..=WORKSPACE_ARTIFACT_LIST_MAX)
        .map(|index| with(&artifact, json!({ "id": format!("page_{index}") })))
        .collect();
    refuses(parse_workspace_artifact_list(&json!({ "artifacts": many })), "at most");

    // A host from this revision on names itself; older fixtures carry none of it.
    let mut hostless = raw.clone();
    at_mut(&mut hostless, "server").as_object_mut().unwrap().remove("host");
    refuses(parse_aiden_remote_contract_fixture(&hostless), "name its host");
    let mut older = raw.clone();
    older.as_object_mut().unwrap().insert("contractRevision", (revision - 1).into());
    at_mut(&mut older, "hostHealth").as_object_mut().unwrap().insert("contractRevision", (revision - 1).into());
    refuses(parse_aiden_remote_contract_fixture(&older), "require contract revision 71");
    for key in [
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    at_mut(&mut older, "server").as_object_mut().unwrap().remove("host");
    assert!(parse_aiden_remote_contract_fixture(&older).unwrap().sections.phone_direction.is_none());

    let schemas = Schemas::load();
    let server = schemas.validator("Server");
    accepts(&server, at(&raw, "server"), "server");
    assert!(!valid(&server, &with(at(&raw, "server"), json!({ "host": { "platform": "darwin", "kind": "phone" } }))));
    let summary = schemas.validator("BotSummary");
    accepts(&summary, &bot, "Bot summary");
    assert!(!valid(&summary, &with(&bot, json!({ "lastTurnEnd": "completed" }))));
    let keep_awake = schemas.validator("KeepAwakeStatus");
    accepts(&keep_awake, at(&raw, "phoneDirection.keepAwake"), "keep awake");
    accepts(&keep_awake, &awake, "keep awake unsupported");
    assert!(!valid(&keep_awake, &with(&awake, json!({ "enabled": true }))));
    assert!(!valid(&keep_awake, &with(&awake, json!({ "active": false }))));
    let update = schemas.validator("KeepAwakeUpdate");
    accepts(&update, at(&raw, "phoneDirection.keepAwakeUpdate"), "keep awake update");
    assert!(!valid(&update, &json!({ "enabled": true })));
    let spend = schemas.validator("BotSpendingList");
    accepts(&spend, &spending, "spend list");
    assert!(!valid(&spend, &with_row(json!({ "spentUsd": 0 }))));
    let list_validator = schemas.validator("WorkspaceArtifactList");
    accepts(&list_validator, &artifacts, "artifact list");
    assert!(!valid(&list_validator, &json!({ "artifacts": [with(&artifact, json!({ "path": "/tmp/page" }))] })));
    let document = openapi_document();
    let paths = at(&document, "paths");
    let usage_enum = at(operation(paths, "/usage", "get"), "parameters.0.schema.enum").as_array().unwrap();
    assert!(usage_enum.iter().any(|value| value.as_str() == Some("month")));
    let artifact_document = operation(paths, "/workspaces/{workspaceId}/artifacts/{artifactId}/document", "get");
    assert_eq!(
        keys(artifact_document.get("responses").unwrap().get("200").unwrap().get("content").unwrap()),
        vec!["text/html"]
    );
}

/// ts: revision 72 carries Live voice for phones behind the negotiable live:voice opt-in
#[test]
fn revision_72_carries_live_voice_for_phones_behind_the_negotiable_live_voice_opt_in() {
    let raw = contract();
    assert_eq!(LIVE_VOICE_CONTRACT_REVISION, 72);
    assert_eq!(CONTRACT_REVISION, 73);
    assert!(negotiable("live:voice"));
    assert_eq!(
        parse_device_capabilities_update_request(&json!({ "accepts": ["live:voice"] })).unwrap(),
        vec!["live:voice"]
    );
    let parsed = parse_aiden_remote_contract_fixture(&raw).unwrap();
    let section = parsed.sections.live_voice.clone().expect("the fixture carries live voice");
    assert_eq!(at(&section, "status.available"), &Value::Bool(true));
    assert_eq!(at(&section, "statusUnavailable.available"), &Value::Bool(false));
    let max_bytes_per_post = at(&section, "start.input.maxBytesPerPost").as_f64().unwrap();
    assert_eq!(max_bytes_per_post % 1_280.0, 0.0);

    let broken = |patch: &dyn Fn(&mut Value)| -> Result<ContractFixture, ProtoError> {
        let mut copy = raw.clone();
        patch(at_mut(&mut copy, "liveVoice"));
        parse_aiden_remote_contract_fixture(&copy)
    };
    refuses(broken(&|live| set(live, "start.input", "sampleRate", json!(48_000))), "16000 Hz");
    refuses(broken(&|live| set(live, "start", "model", json!("chosen-by-phone"))), "unknown field");
    refuses(broken(&|live| set(live, "events.3", "data", json!("not base64!"))), "base64");
    refuses(broken(&|live| set(live, "events.1", "role", json!("system"))), "role");
    refuses(
        broken(&|live| {
            let event = at_mut(live, "events").as_array_mut().and_then(|events| events.last_mut()).unwrap();
            event.as_object_mut().unwrap().insert("reason", json!("crashed"));
        }),
        "reason",
    );
    refuses(broken(&|live| set(live, "statusUnavailable", "reason", json!("quota"))), "reason");
    let mut older = raw.clone();
    older.as_object_mut().unwrap().insert("contractRevision", 71.into());
    at_mut(&mut older, "hostHealth").as_object_mut().unwrap().insert("contractRevision", 71.into());
    refuses(parse_aiden_remote_contract_fixture(&older), "revision 72");

    let schemas = Schemas::load();
    let status = schemas.validator("LiveVoiceStatus");
    accepts(&status, at(&raw, "liveVoice.status"), "live voice status");
    accepts(&status, at(&raw, "liveVoice.statusUnavailable"), "live voice unavailable");
    assert!(!valid(&status, &json!({ "available": true })));
    let session = schemas.validator("LiveVoiceSession");
    accepts(&session, at(&raw, "liveVoice.start"), "live voice start");
    assert!(!valid(&session, &with(at(&raw, "liveVoice.start"), json!({ "apiKey": "x" }))));
    let event = schemas.validator("LiveVoiceEvent");
    for frame in list(&raw, "liveVoice.events") {
        accepts(&event, frame, text(frame, "type"));
    }
    assert!(!valid(&event, &json!({ "type": "caption", "line": 0, "role": "user", "text": "hi", "final": false })));
    let start_request = schemas.validator("LiveVoiceStartRequest");
    assert!(!valid(&start_request, &json!({ "voice": "x" })), "the phone cannot pick a voice");
    let capabilities_update = schemas.validator("DeviceCapabilitiesUpdateRequest");
    accepts(&capabilities_update, &json!({ "accepts": ["live:voice"] }), "live voice opt-in");
}

/// rust-only: Live voice text is bounded as TS `.length` counts it, in UTF-16 units.
#[test]
fn live_voice_captions_are_bounded_in_utf16_units() {
    let caption = |text: String| json!({ "type": "caption", "line": 1, "role": "user", "text": text, "final": true });
    assert!(parse_live_voice_event(&caption("😀".repeat(1_000))).is_ok());
    assert!(parse_live_voice_event(&caption("😀".repeat(1_001))).is_err());
}
