//! The v0.2 sections of `parseAidenRemoteContractFixture`: raw uploads (revision 50), browser
//! recordings (46), stopped steps (62), stream recovery snapshots (65) and the Agent Slider (70).
//!
//! The v0.1 sections live in [`crate::contract`]. Each section is optional in the fixture and
//! present only at or after the revision that introduced it, exactly as the TS reader gates it.

use aiden_generation_core::recaps::NoRecaps;
use aiden_generation_core::timeline::parse_generation_timeline_value;
use aiden_json::{Object, Value};

use crate::agent_slider::{AgentSlider, parse_agent_slider};
use crate::bot::{LIVE_VOICE_CONTRACT_REVISION, MOBILE_SIMULATORS_CONTRACT_REVISION, VOICE_INPUT_CONTRACT_REVISION};
use crate::dto::{ChatProjection, parse_chat_projection_labelled};
use crate::error::{ProtoError, fail};
use crate::limits::{
    AGENT_ACCEPTANCE_CONTRACT_REVISION, AGENT_BACKGROUND_CONTRACT_REVISION, AGENT_CONTROL_CONTRACT_REVISION,
    AGENT_CUSTOM_CONTRACT_REVISION, AGENT_QUESTIONS_CONTRACT_REVISION, AGENT_SLIDER_CONTRACT_REVISION,
    AGENT_USAGE_CONTRACT_REVISION, AGENT_WATCHDOG_CONTRACT_REVISION, AGENT_WORKFLOW_RESUME_CONTRACT_REVISION,
    AGENT_WORKFLOWS_CONTRACT_REVISION, AGENT_WORKTREES_CONTRACT_REVISION, APP_PROPOSALS_CONTRACT_REVISION,
    ATTACHMENT_NAME_HEADER, BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION, BACKGROUND_JOBS_CONTRACT_REVISION,
    BROWSER_RECORDINGS_CONTRACT_REVISION, CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION, NEW_WORKTREE_CONTRACT_REVISION,
    PAIRING_REQUESTS_CONTRACT_REVISION, PHONE_DIRECTION_CONTRACT_REVISION, PHONE_RUN_CONTRACT_REVISION,
    RAW_UPLOADS_CONTRACT_REVISION, SEAMLESS_SYNC_CONTRACT_REVISION, STOPPED_BY_USER_CONTRACT_REVISION,
    STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION,
};
use crate::sse::{StreamEvent, assert_ordered_events, parse_stream_event, safe_integer};
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES`.
pub const RAW_UPLOAD_MIME_TYPES: [&str; 2] = ["image/png", "image/jpeg"];

/// `AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES`.
pub const STREAM_SNAPSHOT_REASON_CAPABILITIES: [&str; 1] = ["stream:snapshot-reasons"];

/// `AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES`.
pub const AGENT_SLIDER_CAPABILITIES: [&str; 1] = ["chat:agent-slider"];

/// A fixture record with exactly `required` plus `optional` keys (`requiredFixtureRecord`).
pub(crate) fn fixture_record<'a>(
    value: Option<&'a Value>,
    label: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a Object, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} is invalid."));
    };
    if let Some(key) = record.keys().map(String::as_str).find(|key| !required.contains(key) && !optional.contains(key))
    {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    if let Some(key) = required.iter().copied().find(|key| !record.contains_key(key)) {
        return fail(format!("{label} is missing {key}."));
    }
    Ok(record)
}

fn section<'a>(fixture: &'a Object, key: &str) -> Option<&'a Value> {
    fixture.get(key)
}

/// `encodeAidenRemoteAttachmentName`: `encodeURIComponent` plus `!'()*`.
pub fn encode_attachment_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.as_bytes() {
        let character = char::from(*byte);
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | '~') {
            out.push(character);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Revision 62: a stopped timeline with the steps that read as stopped and as issues.
#[derive(Debug, Clone, PartialEq)]
pub struct StoppedStepsFixture {
    /// The projected timeline the parser keeps.
    pub timeline: Value,
    /// Steps Stop cancelled.
    pub stopped_step_ids: Vec<String>,
    /// Steps that still read as issues.
    pub issue_step_ids: Vec<String>,
}

/// Revision 65: gap and reset snapshot streams.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamRecoveryFixture {
    /// Connection-local gap snapshots.
    pub gap_events: Vec<StreamEvent>,
    /// The same boundary without a reason (an older host).
    pub legacy_gap_snapshot: StreamEvent,
    /// A contiguous provider reset.
    pub reset_events: Vec<StreamEvent>,
}

/// Revision 50: one raw attachment upload.
#[derive(Debug, Clone, PartialEq)]
pub struct RawUploadsFixture {
    /// The request as the Mac sends it.
    pub request: Value,
    /// The staged attachment reference.
    pub response: Value,
    /// The refusal without `attachments:raw`.
    pub without_grant: crate::dto::ErrorEnvelope,
}

/// Revision 46: a recording stop step and where its video is read.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserRecordingsFixture {
    /// The completed `browser_recording_stop` tool step.
    pub step: Value,
    /// The path under the base path.
    pub recording_path: String,
}

/// Revision 70: the slider, a turn a ready stop sends and the chat afterwards.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSliderFixture {
    /// The `agentSlider` of a `GET /models` body.
    pub slider: AgentSlider,
    /// The `GET /models` body carrying it.
    pub models: Value,
    /// The `POST /chats/{chatId}/turns` body.
    pub turn_request: Value,
    /// The chat after the turn.
    pub chat: ChatProjection,
}

/// Every v0.2 fixture section this build reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FixtureSections {
    /// `stoppedSteps`.
    pub stopped_steps: Option<StoppedStepsFixture>,
    /// `streamRecovery`.
    pub stream_recovery: Option<StreamRecoveryFixture>,
    /// `rawUploads`.
    pub raw_uploads: Option<RawUploadsFixture>,
    /// `browserRecordings`.
    pub browser_recordings: Option<BrowserRecordingsFixture>,
    /// `agentSlider`.
    pub agent_slider: Option<AgentSliderFixture>,
    /// `mobileSimulators` (revision 26).
    pub mobile_simulators: Option<Value>,
    /// `voiceInput` (revision 60).
    pub voice_input: Option<Value>,
    /// `phoneDirection` (revision 71).
    pub phone_direction: Option<Value>,
    /// `liveVoice` (revision 72).
    pub live_voice: Option<Value>,
    /// `chatNewWorktree` (revision 53).
    pub chat_new_worktree: Option<crate::fork::NewWorktreeFixture>,
    /// `continueInNewChat` (revision 64).
    pub continue_in_new_chat: Option<crate::fork::ContinueInNewChatFixture>,
    /// `backgroundJobs` (revision 49).
    pub background_jobs: Option<crate::background_jobs::BackgroundJobsFixture>,
    /// `backgroundJobsChatSettled` (revision 63).
    pub background_jobs_chat_settled: Option<crate::background_jobs::BackgroundJobs>,
    /// `pairingRequests` (revision 20).
    pub pairing_requests: Option<crate::pairing_requests_fixture::PairingRequestsFixture>,
    /// `phoneRunEvents` (revision 24): a phone's projected run stream.
    pub phone_run_events: Option<Value>,
    /// `agentRoster`.
    pub agent_roster: Option<crate::agent_roster::ChatAgentRoster>,
    /// `agentInterrupt`.
    pub agent_interrupt: Option<crate::agent_roster::AgentInterruptFixture>,
    /// `agentWorktrees` (revision 73).
    pub agent_worktrees: Option<crate::agent_roster::AgentWorktreesFixture>,
    /// `agentBackground` (revision 73).
    pub agent_background: Option<crate::agent_roster::AgentBackgroundFixture>,
    /// `agentControl` (revision 73).
    pub agent_control: Option<crate::agent_roster::AgentControlFixture>,
    /// `agentQuestions` (revision 73).
    pub agent_questions: Option<crate::agent_roster::AgentQuestionsFixture>,
    /// `agentAcceptance` (revision 73).
    pub agent_acceptance: Option<crate::agent_roster::AgentAcceptanceFixture>,
    /// `agentCustom` (revision 73).
    pub agent_custom: Option<crate::agent_roster::AgentCustomFixture>,
    /// `agentUsage` (revision 73).
    pub agent_usage: Option<crate::agent_roster::AgentUsageFixture>,
    /// `agentWatchdog` (revision 73).
    pub agent_watchdog: Option<crate::agent_roster::AgentWatchdogFixture>,
    /// `agentWorkflows` (revision 73).
    pub agent_workflows: Option<crate::agent_roster::AgentWorkflowsFixture>,
    /// `agentWorkflowResume` (revision 73).
    pub agent_workflow_resume: Option<crate::agent_roster::AgentWorkflowResumeFixture>,
    /// `seamlessSync` (revision 74).
    pub seamless_sync: Option<crate::seamless_sync::SeamlessSyncFixture>,
    /// `appProposals` (revision 75).
    pub app_proposals: Option<Object>,
}

fn contract_revision(fixture: &Object) -> Result<u32, ProtoError> {
    match fixture.get("contractRevision").and_then(Value::as_f64) {
        Some(revision) if revision >= 0.0 && revision <= f64::from(u32::MAX) && revision.fract() == 0.0 => {
            Ok(revision as u32)
        }
        _ => fail("Aiden Remote fixture field contractRevision must be a safe integer."),
    }
}

/// The v0.2 sections of `parseAidenRemoteContractFixture`, each gated by its revision.
pub fn parse_fixture_sections(fixture: &Value) -> Result<FixtureSections, ProtoError> {
    let Some(fixture) = fixture.as_object() else {
        return fail("Aiden Remote contract fixture must be an object.");
    };
    let revision = contract_revision(fixture)?;
    let mut sections = FixtureSections::default();
    // Revision 19: host health, the host feed, run streams, the messages window and run control
    // share this fixture; below 19 they are simply absent.
    if revision >= 19 {
        let instance_id = fixture
            .get("pairingBootstrap")
            .and_then(|bootstrap| bootstrap.get("instanceId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(value) = section(fixture, "hostHealth") {
            crate::host_feed_fixture::parse_host_health(value, &instance_id, revision)?;
        }
        if let Some(value) = section(fixture, "hostFeedEvents") {
            crate::host_feed_fixture::parse_host_feed_events(value)?;
        }
        if let Some(value) = section(fixture, "runEvents") {
            crate::run_events::parse_run_event_sequence(
                value,
                "Fixture run events",
                crate::run_events::RunEventProjection::Host,
            )?;
        }
        if let Some(value) = section(fixture, "messagesWindow") {
            crate::host_feed_fixture::parse_messages_window(value, revision)?;
        }
        if let Some(value) = section(fixture, "runControlError") {
            crate::contract::parse_error_envelope(Some(value), "Fixture run control error")?;
        }
    }
    if let Some(value) = section(fixture, "pairingRequests") {
        if revision < PAIRING_REQUESTS_CONTRACT_REVISION {
            return fail("Pairing request fixtures require contract revision 20.");
        }
        sections.pairing_requests = Some(crate::pairing_requests_fixture::parse_pairing_requests_fixture(value)?);
    }
    if let Some(value) = section(fixture, "phoneRunEvents") {
        if revision < PHONE_RUN_CONTRACT_REVISION {
            return fail("Phone run fixtures require contract revision 24.");
        }
        crate::run_events::parse_run_event_sequence(
            value,
            "Fixture phone run events",
            crate::run_events::RunEventProjection::Phone,
        )?;
        sections.phone_run_events = Some(value.clone());
    }
    if let Some(value) = section(fixture, "mobileSimulators") {
        if revision < MOBILE_SIMULATORS_CONTRACT_REVISION {
            return fail(format!(
                "Mobile simulator fixtures require contract revision {MOBILE_SIMULATORS_CONTRACT_REVISION}."
            ));
        }
        sections.mobile_simulators = Some(crate::mobile_simulators::parse_mobile_simulators_fixture(value)?);
    }
    if let Some(value) = section(fixture, "browserRecordings") {
        if revision < BROWSER_RECORDINGS_CONTRACT_REVISION {
            return fail(format!(
                "Browser recording fixtures require contract revision {BROWSER_RECORDINGS_CONTRACT_REVISION}."
            ));
        }
        sections.browser_recordings = Some(parse_browser_recordings_fixture(value)?);
    }
    if let Some(value) = section(fixture, "backgroundJobs") {
        if revision < BACKGROUND_JOBS_CONTRACT_REVISION {
            return fail(format!(
                "Background job fixtures require contract revision {BACKGROUND_JOBS_CONTRACT_REVISION}."
            ));
        }
        sections.background_jobs = Some(crate::background_jobs::parse_background_jobs_fixture(value)?);
    }
    if let Some(value) = section(fixture, "rawUploads") {
        if revision < RAW_UPLOADS_CONTRACT_REVISION {
            return fail(format!("Raw upload fixtures require contract revision {RAW_UPLOADS_CONTRACT_REVISION}."));
        }
        sections.raw_uploads = Some(parse_raw_uploads_fixture(value)?);
    }
    if let Some(value) = section(fixture, "chatNewWorktree") {
        if revision < NEW_WORKTREE_CONTRACT_REVISION {
            return fail(format!("New worktree fixtures require contract revision {NEW_WORKTREE_CONTRACT_REVISION}."));
        }
        sections.chat_new_worktree = Some(crate::fork::parse_new_worktree_fixture(value)?);
    }
    if let Some(value) = section(fixture, "continueInNewChat") {
        if revision < CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION {
            return fail(format!(
                "Continue in a new chat fixtures require contract revision {CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION}."
            ));
        }
        sections.continue_in_new_chat = Some(crate::fork::parse_continue_in_new_chat_fixture(value)?);
    }
    if let Some(value) = section(fixture, "streamRecovery") {
        if revision < STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION {
            return fail(format!(
                "Stream recovery fixtures require contract revision {STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION}."
            ));
        }
        sections.stream_recovery = Some(parse_stream_recovery_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentSlider") {
        if revision < AGENT_SLIDER_CONTRACT_REVISION {
            return fail(format!("Agent Slider fixtures require contract revision {AGENT_SLIDER_CONTRACT_REVISION}."));
        }
        sections.agent_slider = Some(parse_agent_slider_fixture(value)?);
    }
    if let Some(value) = section(fixture, "phoneDirection") {
        if revision < PHONE_DIRECTION_CONTRACT_REVISION {
            return fail(format!(
                "Phone direction fixtures require contract revision {PHONE_DIRECTION_CONTRACT_REVISION}."
            ));
        }
        sections.phone_direction = Some(crate::phone_direction::parse_phone_direction_fixture(value)?);
    }
    if let Some(value) = section(fixture, "liveVoice") {
        if revision < LIVE_VOICE_CONTRACT_REVISION {
            return fail(format!("Live voice fixtures require contract revision {LIVE_VOICE_CONTRACT_REVISION}."));
        }
        sections.live_voice = Some(crate::live_voice::parse_live_voice_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentRoster") {
        let roster = crate::agent_roster::parse_chat_agent_roster(Some(value), "Fixture chat agent roster")?;
        if let Some(interrupt_val) = section(fixture, "agentInterrupt") {
            let server_features: Vec<String> = fixture
                .get("server")
                .and_then(Value::as_object)
                .and_then(|s| s.get("features"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            sections.agent_interrupt =
                Some(crate::agent_roster::parse_agent_interrupt_fixture(interrupt_val, &roster, &server_features)?);
        }
        sections.agent_roster = Some(roster);
    }
    if let Some(value) = section(fixture, "agentWorktrees") {
        if revision < AGENT_WORKTREES_CONTRACT_REVISION {
            return fail(format!(
                "Agent worktrees fixtures require contract revision {AGENT_WORKTREES_CONTRACT_REVISION}."
            ));
        }
        sections.agent_worktrees = Some(crate::agent_roster::parse_agent_worktrees_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentBackground") {
        if revision < AGENT_BACKGROUND_CONTRACT_REVISION {
            return fail(format!(
                "Agent background fixtures require contract revision {AGENT_BACKGROUND_CONTRACT_REVISION}."
            ));
        }
        sections.agent_background = Some(crate::agent_roster::parse_agent_background_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentControl") {
        if revision < AGENT_CONTROL_CONTRACT_REVISION {
            return fail(format!(
                "Agent control fixtures require contract revision {AGENT_CONTROL_CONTRACT_REVISION}."
            ));
        }
        sections.agent_control = Some(crate::agent_roster::parse_agent_control_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentQuestions") {
        if revision < AGENT_QUESTIONS_CONTRACT_REVISION {
            return fail(format!(
                "Agent questions fixtures require contract revision {AGENT_QUESTIONS_CONTRACT_REVISION}."
            ));
        }
        sections.agent_questions = Some(crate::agent_roster::parse_agent_questions_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentAcceptance") {
        if revision < AGENT_ACCEPTANCE_CONTRACT_REVISION {
            return fail(format!(
                "Agent acceptance fixtures require contract revision {AGENT_ACCEPTANCE_CONTRACT_REVISION}."
            ));
        }
        sections.agent_acceptance = Some(crate::agent_roster::parse_agent_acceptance_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentCustom") {
        if revision < AGENT_CUSTOM_CONTRACT_REVISION {
            return fail(format!("Agent custom fixtures require contract revision {AGENT_CUSTOM_CONTRACT_REVISION}."));
        }
        sections.agent_custom = Some(crate::agent_roster::parse_agent_custom_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentUsage") {
        if revision < AGENT_USAGE_CONTRACT_REVISION {
            return fail(format!("Agent usage fixtures require contract revision {AGENT_USAGE_CONTRACT_REVISION}."));
        }
        sections.agent_usage = Some(crate::agent_roster::parse_agent_usage_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentWatchdog") {
        if revision < AGENT_WATCHDOG_CONTRACT_REVISION {
            return fail(format!(
                "Agent watchdog fixtures require contract revision {AGENT_WATCHDOG_CONTRACT_REVISION}."
            ));
        }
        sections.agent_watchdog = Some(crate::agent_roster::parse_agent_watchdog_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentWorkflows") {
        if revision < AGENT_WORKFLOWS_CONTRACT_REVISION {
            return fail(format!(
                "Agent workflows fixtures require contract revision {AGENT_WORKFLOWS_CONTRACT_REVISION}."
            ));
        }
        sections.agent_workflows = Some(crate::agent_roster::parse_agent_workflows_fixture(value)?);
    }
    if let Some(value) = section(fixture, "agentWorkflowResume") {
        if revision < AGENT_WORKFLOW_RESUME_CONTRACT_REVISION {
            return fail(format!(
                "Agent workflow resume fixtures require contract revision {AGENT_WORKFLOW_RESUME_CONTRACT_REVISION}."
            ));
        }
        sections.agent_workflow_resume = Some(crate::agent_roster::parse_agent_workflow_resume_fixture(value)?);
    }
    if let Some(value) = section(fixture, "seamlessSync") {
        if revision < SEAMLESS_SYNC_CONTRACT_REVISION {
            return fail(format!(
                "Seamless sync fixtures require contract revision {SEAMLESS_SYNC_CONTRACT_REVISION}."
            ));
        }
        sections.seamless_sync = Some(crate::seamless_sync::parse_seamless_sync_fixture(value)?);
    }
    if let Some(value) = section(fixture, "appProposals") {
        if revision < APP_PROPOSALS_CONTRACT_REVISION {
            return fail(format!(
                "App proposals fixtures require contract revision {APP_PROPOSALS_CONTRACT_REVISION}."
            ));
        }
        let Some(proposals) = value.as_object() else { return fail("App proposals fixture must be an object.") };
        sections.app_proposals = Some(proposals.clone());
    }
    if let Some(value) = section(fixture, "voiceInput") {
        if revision < VOICE_INPUT_CONTRACT_REVISION {
            return fail(format!("Voice input fixtures require contract revision {VOICE_INPUT_CONTRACT_REVISION}."));
        }
        sections.voice_input = Some(crate::voice_input::parse_voice_input_fixture(value)?);
    }
    if let Some(value) = section(fixture, "stoppedSteps") {
        if revision < STOPPED_BY_USER_CONTRACT_REVISION {
            return fail(format!(
                "Stopped step fixtures require contract revision {STOPPED_BY_USER_CONTRACT_REVISION}."
            ));
        }
        sections.stopped_steps = Some(parse_stopped_steps_fixture(value)?);
    }
    if let Some(value) = section(fixture, "backgroundJobsChatSettled") {
        if revision < BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION {
            return fail(format!(
                "Chat-settled background job fixtures require contract revision {BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION}."
            ));
        }
        sections.background_jobs_chat_settled =
            Some(crate::background_jobs::parse_background_jobs_chat_settled_fixture(value)?);
    }
    Ok(sections)
}

/// `parseBrowserRecordingsFixture`.
pub fn parse_browser_recordings_fixture(value: &Value) -> Result<BrowserRecordingsFixture, ProtoError> {
    let fixture = fixture_record(Some(value), "Browser recordings fixture", &["step", "recordingPath"], &[])?;
    let step_value = fixture.get("step");
    let timeline = aiden_json::json!({
        "version": 3,
        "generationId": "fixture",
        "status": "completed",
        "startedAt": 0,
        "finishedAt": 0,
        "steps": [step_value.cloned().unwrap_or(Value::Null)],
    });
    let parsed = parse_generation_timeline_value(&timeline, None, None, &NoRecaps);
    let step = parsed
        .as_ref()
        .and_then(|timeline| timeline.get("steps"))
        .and_then(Value::as_array)
        .and_then(|steps| steps.first());
    let recording_id = step
        .filter(|step| step.get("kind").and_then(Value::as_str) == Some("tool"))
        .and_then(|step| step.get("recording"))
        .and_then(|recording| recording.get("id"))
        .and_then(Value::as_str);
    let Some(recording_id) = recording_id else {
        return fail("Browser recordings fixture step must be a completed recording stop with its recap.");
    };
    let path = fixture.get("recordingPath").and_then(Value::as_str).unwrap_or_default();
    let safe = path.strip_prefix("/chats/").is_some_and(|rest| {
        rest.split_once("/recordings/")
            .is_some_and(|(chat, recording)| safe_segment(chat, 128) && safe_segment(recording, 128))
    });
    if !safe || !path.ends_with(&format!("/{recording_id}")) {
        return fail("Browser recordings fixture recordingPath must name the recording.");
    }
    Ok(BrowserRecordingsFixture { step: step_value.cloned().unwrap_or(Value::Null), recording_path: path.to_owned() })
}

fn safe_segment(value: &str, maximum: usize) -> bool {
    (1..=maximum).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// `parseRawUploadsFixture`.
pub fn parse_raw_uploads_fixture(value: &Value) -> Result<RawUploadsFixture, ProtoError> {
    let fixture = fixture_record(
        Some(value),
        "Raw uploads fixture",
        &["capability", "request", "response", "withoutGrant"],
        &[],
    )?;
    if fixture.get("capability").and_then(Value::as_str) != Some("attachments:raw") {
        return fail("Raw uploads need attachments:raw.");
    }
    let request = fixture_record(
        fixture.get("request"),
        "Raw upload request",
        &["method", "path", "contentType", "contentLength", "nameHeader", "name", "encodedName", "bodyBase64"],
        &[],
    )?;
    let required =
        |record: &Object, key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned).unwrap_or_default();
    let content_type = required(request, "contentType");
    let name = required(request, "name");
    let encoded_name = required(request, "encodedName");
    let body_base64 = required(request, "bodyBase64");
    let path = required(request, "path");
    let body = decode_base64(&body_base64);
    let route = path.strip_prefix('/').is_some_and(|rest| {
        rest.split_once('/').is_some_and(|(root, tail)| {
            matches!(root, "chats" | "bots")
                && tail.strip_suffix("/attachments").is_some_and(|id| safe_segment(id, 128))
        })
    });
    if request.get("method").and_then(Value::as_str) != Some("POST") || !route {
        return fail("A raw upload posts to a chat or Bot upload route.");
    }
    if !RAW_UPLOAD_MIME_TYPES.contains(&content_type.as_str()) {
        return fail("A raw upload is a PNG or JPEG.");
    }
    let declared = safe_integer(request.get("contentLength"));
    if declared != Some(body.len() as i64) || encode_base64(&body) != body_base64 {
        return fail("A raw upload declares its exact length.");
    }
    if request.get("nameHeader").and_then(Value::as_str) != Some(ATTACHMENT_NAME_HEADER) {
        return fail("A raw upload names its header.");
    }
    if encode_attachment_name(&name) != encoded_name {
        return fail("The encoded name is the name, percent-encoded.");
    }
    let response = fixture_record(
        fixture.get("response"),
        "Raw upload response",
        &["id", "name", "mimeType", "kind", "size", "expiresAt"],
        &[],
    )?;
    let id = required(response, "id");
    let staged_id = id.strip_prefix("att_").is_some_and(|rest| {
        rest.len() == 43 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    if !staged_id {
        return fail("A staged upload has an att_ id.");
    }
    if response.get("name").and_then(Value::as_str) != Some(name.as_str())
        || response.get("mimeType").and_then(Value::as_str) != Some(content_type.as_str())
        || response.get("kind").and_then(Value::as_str) != Some("image")
        || safe_integer(response.get("size")) != Some(body.len() as i64)
    {
        return fail("The staged reference describes the picture sent.");
    }
    let expires_at = required(response, "expiresAt");
    parse_rfc3339(&expires_at, "A staged upload expiry")?;
    let without_grant =
        crate::contract::parse_error_envelope(fixture.get("withoutGrant"), "Raw upload without the grant")?;
    if without_grant.error.code != crate::ErrorCode::CapabilityDenied {
        return fail("Raw bytes without the grant are capability_denied.");
    }
    Ok(RawUploadsFixture {
        request: fixture.get("request").cloned().unwrap_or(Value::Null),
        response: fixture.get("response").cloned().unwrap_or(Value::Null),
        without_grant,
    })
}

/// Standard base64 with padding, as `Buffer.from(value, "base64")` reads it.
pub fn decode_base64(value: &str) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for byte in value.bytes().filter(|byte| *byte != b'=') {
        let Some(index) = alphabet.iter().position(|candidate| *candidate == byte) else {
            return Vec::new();
        };
        buffer = (buffer << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    bytes
}

fn encode_base64(bytes: &[u8]) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut buffer = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            buffer |= u32::from(*byte) << (16 - index * 8);
        }
        for index in 0..4 {
            if index < chunk.len() + 1 {
                let slot = (buffer >> (18 - index * 6)) & 0x3f;
                out.push(char::from(alphabet[slot as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `parseStoppedStepsFixture`.
pub fn parse_stopped_steps_fixture(value: &Value) -> Result<StoppedStepsFixture, ProtoError> {
    let fixture =
        fixture_record(Some(value), "Stopped step fixture", &["timeline", "stoppedStepIds", "issueStepIds"], &[])?;
    let timeline =
        parse_generation_timeline_value(fixture.get("timeline").unwrap_or(&Value::Null), None, None, &NoRecaps)
            .ok_or_else(|| ProtoError::new("Stopped step fixture timeline must be a valid timeline."))?;
    let ids = |key: &str| -> Result<Vec<String>, ProtoError> {
        let Some(list) = fixture.get(key).and_then(Value::as_array) else {
            return fail(format!("Stopped step fixture {key} must be strings."));
        };
        list.iter()
            .map(|id| {
                id.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ProtoError::new(format!("Stopped step fixture {key} must be strings.")))
            })
            .collect()
    };
    let stopped_step_ids = ids("stoppedStepIds")?;
    let issue_step_ids = ids("issueStepIds")?;
    let named: Vec<&str> = timeline
        .get("claimCheck")
        .and_then(|claim| claim.get("stepIds"))
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let (mut stopped, mut issues) = (Vec::new(), Vec::new());
    for step in timeline.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if step.get("kind").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let id = step.get("id").and_then(Value::as_str).unwrap_or_default();
        let status = step.get("status").and_then(Value::as_str);
        if status == Some("cancelled") && step.get("stoppedByUser") == Some(&Value::Bool(true)) && !named.contains(&id)
        {
            stopped.push(id.to_owned());
        } else if matches!(status, Some("failed" | "blocked" | "cancelled")) {
            issues.push(id.to_owned());
        }
    }
    if stopped != stopped_step_ids || issues != issue_step_ids {
        return fail("Stopped step fixture marks different steps than the parser.");
    }
    Ok(StoppedStepsFixture { timeline, stopped_step_ids, issue_step_ids })
}

/// `parseStreamRecoveryFixture`.
pub fn parse_stream_recovery_fixture(value: &Value) -> Result<StreamRecoveryFixture, ProtoError> {
    let fixture = fixture_record(
        Some(value),
        "Stream recovery fixture",
        &["capability", "gapEvents", "legacyGapSnapshot", "resetEvents"],
        &[],
    )?;
    if fixture.get("capability").and_then(Value::as_str) != Some(STREAM_SNAPSHOT_REASON_CAPABILITIES[0]) {
        return fail("Stream recovery fixture must name stream:snapshot-reasons.");
    }
    let sequence = |key: &str, label: &str| -> Result<Vec<StreamEvent>, ProtoError> {
        let Some(list) = fixture.get(key).and_then(Value::as_array).filter(|list| list.len() >= 2) else {
            return fail(format!("{label} must be a non-empty event sequence."));
        };
        let mut events = Vec::with_capacity(list.len());
        for entry in list {
            let event = parse_stream_event(entry)
                .map_err(|error| ProtoError::new(format!("{label}: {}", error.message())))?
                .ok_or_else(|| ProtoError::new(format!("{label} must contain known stream events.")))?;
            events.push(event);
        }
        assert_ordered_events(&events)?;
        Ok(events)
    };
    let gap_events = sequence("gapEvents", "Stream recovery gapEvents")?;
    let starts_well = gap_events.first().is_some_and(|event| {
        event.event_type == crate::EventType::Snapshot
            && event.payload.get("reason").and_then(Value::as_str) == Some("gap")
            && event.sequence > 1
    });
    if !starts_well || gap_events.last().is_none_or(|event| !event.terminal) {
        return fail("Stream recovery gapEvents must start with a lagging gap snapshot and end terminally.");
    }
    let legacy = parse_stream_event(fixture.get("legacyGapSnapshot").unwrap_or(&Value::Null))
        .map_err(|error| ProtoError::new(format!("Stream recovery legacyGapSnapshot: {}", error.message())))?
        .ok_or_else(|| ProtoError::new("Stream recovery legacyGapSnapshot must be a known stream event."))?;
    let Some(boundary) = gap_events.first() else {
        return fail("Stream recovery gapEvents must be a non-empty event sequence.");
    };
    let same_boundary = legacy.event_type == crate::EventType::Snapshot
        && !legacy.payload.contains_key("reason")
        && legacy.stream_id == boundary.stream_id
        && legacy.sequence == boundary.sequence
        && legacy.payload.get("nextSequence") == boundary.payload.get("nextSequence");
    if !same_boundary {
        return fail("Stream recovery legacyGapSnapshot must omit reason for the same boundary.");
    }
    let reset_events = sequence("resetEvents", "Stream recovery resetEvents")?;
    let reset = reset_events
        .iter()
        .find(|event| event.event_type == crate::EventType::Snapshot)
        .ok_or_else(|| ProtoError::new("Resetting recovery needs a reset snapshot."))?;
    if reset.payload.get("reason").and_then(Value::as_str) != Some("reset")
        || reset_events.first().is_none_or(|event| event.sequence != 1)
        || reset_events.last().is_none_or(|event| !event.terminal)
    {
        return fail(
            "Stream recovery resetEvents must contain a contiguous provider reset snapshot and end terminally.",
        );
    }
    Ok(StreamRecoveryFixture { gap_events, legacy_gap_snapshot: legacy, reset_events })
}

/// `parseAgentSliderFixture`.
pub fn parse_agent_slider_fixture(value: &Value) -> Result<AgentSliderFixture, ProtoError> {
    let fixture =
        fixture_record(Some(value), "Agent Slider fixture", &["capability", "models", "turnRequest", "chat"], &[])?;
    if fixture.get("capability").and_then(Value::as_str) != Some(AGENT_SLIDER_CAPABILITIES[0]) {
        return fail("Agent Slider fixture must name chat:agent-slider.");
    }
    let models =
        fixture_record(fixture.get("models"), "Agent Slider models", &["providers", "defaults", "agentSlider"], &[])?;
    if !models.get("providers").is_some_and(|providers| providers.is_array())
        || !models.get("defaults").is_some_and(|defaults| defaults.is_object())
    {
        return fail("Agent Slider models must carry providers and defaults.");
    }
    let slider =
        parse_agent_slider(models.get("agentSlider").unwrap_or(&Value::Null), "Agent Slider models agentSlider")?;
    let turn = fixture_record(
        fixture.get("turnRequest"),
        "Agent Slider turnRequest",
        &["text", "providerId", "modelId", "saveSelection"],
        &["thinkingLevel"],
    )?;
    if turn.get("saveSelection") != Some(&Value::Bool(true)) {
        return fail("Agent Slider turnRequest saves its stop with saveSelection true.");
    }
    let chat = parse_chat_projection_labelled(fixture.get("chat").unwrap_or(&Value::Null), "Agent Slider chat")?;
    let turn_provider = turn.get("providerId").and_then(Value::as_str);
    let turn_model = turn.get("modelId").and_then(Value::as_str);
    let turn_level = turn.get("thinkingLevel").and_then(Value::as_str);
    let sent = slider.stops.iter().find(|stop| {
        stop.availability == "ready"
            && stop.provider_id.as_deref() == turn_provider
            && stop.model_id.as_deref() == turn_model
            && stop.thinking_level.as_deref() == turn_level
    });
    let Some(sent) = sent else {
        return fail("Agent Slider turnRequest must send exactly a ready stop's selection.");
    };
    let chat_level = chat.thinking_level.map(|level| match level {
        crate::dto::ThinkingLevel::Off => "off",
        crate::dto::ThinkingLevel::Low => "low",
        crate::dto::ThinkingLevel::Medium => "medium",
        crate::dto::ThinkingLevel::High => "high",
        crate::dto::ThinkingLevel::Xhigh => "xhigh",
        crate::dto::ThinkingLevel::Max => "max",
    });
    if chat.provider_id.as_deref() != sent.provider_id.as_deref()
        || chat.model_id.as_deref() != sent.model_id.as_deref()
        || chat_level != sent.thinking_level.as_deref()
    {
        return fail("Agent Slider chat must carry the sent stop's selection.");
    }
    Ok(AgentSliderFixture {
        slider,
        models: fixture.get("models").cloned().unwrap_or(Value::Null),
        turn_request: fixture.get("turnRequest").cloned().unwrap_or(Value::Null),
        chat,
    })
}
