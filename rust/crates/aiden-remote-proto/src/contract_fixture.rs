//! The whole canonical contract fixture (`parseAidenRemoteContractFixture` in
//! `main/services/aiden-remote-protocol.ts`), assembled from the section parsers of this crate.
//!
//! [`parse_aiden_remote_contract_fixture`] validates the core, Bot, host-feed and optional
//! revision-gated sections together, checks the agreements the TS reader checks between the
//! canonical Chat, stream input, chat progress projections and Bot catalog, and returns the parsed
//! fixture.

use aiden_json::{Object, Value};

use crate::agent_roster::parse_chat_agent_roster;
use crate::bot::fixture::{BotContractFixture, parse_bot_contract_fixture};
use crate::contract::ContractCore;
use crate::dto::{StreamInputRequest, StreamInputResult, parse_stream_input_request, parse_stream_input_result};
use crate::error::{ProtoError, fail};
use crate::fixture::{FixtureSections, fixture_record, parse_fixture_sections};
use crate::limits::PROTOCOL_VERSION;
use crate::progress::parse_task_progress;
use crate::sse::StreamEvent;
use crate::tokens::{Capability, EventType};

/// The validated `streamInput` section: a request and the host's admission answer.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamInputFixture {
    /// The submitted input.
    pub request: StreamInputRequest,
    /// Its result.
    pub response: StreamInputResult,
}

/// `parseAidenRemoteContractFixture`: every canonical fixture section, decoded and cross-checked.
#[derive(Debug, Clone)]
pub struct ContractFixture {
    /// Always `PROTOCOL_VERSION` (1).
    pub protocol_version: u8,
    /// Core v0.1 sections: health, pairing, server, chat, summaries, events and error.
    pub core: ContractCore,
    /// The Bot sections and their agreements.
    pub bot: BotContractFixture,
    /// Revision-gated optional sections.
    pub sections: FixtureSections,
    /// `streamInput`.
    pub stream_input: StreamInputFixture,
    /// `speechStatus` (opaque fixture sample).
    pub speech_status: Value,
    /// `speechTranscription` (opaque fixture sample).
    pub speech_transcription: Value,
    /// `chatProgressEvents`: nonterminal projections on the canonical Chat channel.
    pub chat_progress_events: Vec<StreamEvent>,
}

fn string_array(values: &[Capability]) -> Value {
    Value::Array(values.iter().map(|value| Value::from(value.as_str())).collect())
}

impl ContractFixture {
    /// The fixture as JSON in the shape the TS reader returns (the fields checked here).
    pub fn to_value(&self) -> Result<Value, ProtoError> {
        let mut out = Object::new();
        out.insert("contractRevision", self.core.contract_revision.into());
        out.insert("protocolVersion", i32::from(self.protocol_version).into());
        out.insert("capabilities", string_array(&self.core.capabilities));
        out.insert(
            "server",
            aiden_json::to_value(&self.core.server)
                .map_err(|error| ProtoError::new(format!("Fixture server could not be serialized: {error}")))?,
        );
        out.insert(
            "pairingExchange",
            aiden_json::to_value(&self.core.pairing_exchange).map_err(|error| {
                ProtoError::new(format!("Fixture pairing exchange could not be serialized: {error}"))
            })?,
        );
        out.insert(
            "chat",
            aiden_json::to_value(&self.core.chat)
                .map_err(|error| ProtoError::new(format!("Fixture chat could not be serialized: {error}")))?,
        );
        out.insert("events", Value::Array(self.core.events.iter().map(StreamEvent::to_value).collect()));
        out.insert(
            "streamInput",
            aiden_json::json!({
                "request": aiden_json::to_value(&self.stream_input.request)
                    .map_err(|error| ProtoError::new(format!("Fixture stream input could not be serialized: {error}")))?,
                "response": aiden_json::to_value(&self.stream_input.response)
                    .map_err(|error| ProtoError::new(format!("Fixture stream input could not be serialized: {error}")))?,
            }),
        );
        out.insert("speechStatus", self.speech_status.clone());
        out.insert("speechTranscription", self.speech_transcription.clone());
        out.insert("botCapabilityCatalog", self.bot.bot_capability_catalog.clone());
        out.insert(
            "chatProgressEvents",
            Value::Array(self.chat_progress_events.iter().map(StreamEvent::to_value).collect()),
        );
        if let Some(value) = &self.sections.mobile_simulators {
            out.insert("mobileSimulators", value.clone());
        }
        if let Some(value) = &self.sections.voice_input {
            out.insert("voiceInput", value.clone());
        }
        if let Some(value) = &self.sections.phone_direction {
            out.insert("phoneDirection", value.clone());
        }
        if let Some(value) = &self.sections.live_voice {
            out.insert("liveVoice", value.clone());
        }
        if let Some(fixture) = &self.sections.seamless_sync {
            out.insert("seamlessSync", fixture.to_value());
        }
        if let Some(fixture) = &self.sections.app_proposals {
            out.insert("appProposals", Value::Object(fixture.clone()));
        }
        Ok(Value::Object(out))
    }
}

fn parse_stream_input_fixture(raw: &Value, core: &ContractCore) -> Result<StreamInputFixture, ProtoError> {
    let Some(section) = raw.get("streamInput") else {
        return fail("Stream input fixture must be an object.");
    };
    let record = fixture_record(Some(section), "Stream input fixture", &["request", "response"], &[])?;
    let request = parse_stream_input_request(record.get("request").unwrap_or(&Value::Null))?;
    let response = parse_stream_input_result(record.get("response").unwrap_or(&Value::Null))?;
    if response.chat_id != core.chat.id || response.mode != request.mode {
        return fail("Canonical stream input fixture must target the canonical Chat.");
    }
    if let Some(turn_start) = raw.get("turnStart").and_then(Value::as_object) {
        if let Some(stream_id) = turn_start.get("streamId").and_then(Value::as_str)
            && response.stream_id != stream_id
        {
            return fail("Canonical stream input fixture must target the canonical stream.");
        }
        if let Some(turn_id) = turn_start.get("turnId").and_then(Value::as_str)
            && response.turn_id != turn_id
        {
            return fail("Canonical stream input fixture must target the canonical turn.");
        }
    }
    Ok(StreamInputFixture { request, response })
}

fn parse_chat_progress_events(raw: &Value, chat_id: &str) -> Result<Vec<StreamEvent>, ProtoError> {
    let Some(raw_events) = raw.get("chatProgressEvents").and_then(Value::as_array) else {
        return fail("Fixture chat progress events must be an array.");
    };
    let task_progress = parse_task_progress(raw.get("taskProgress"), "Fixture chat task progress")?;
    let agent_roster = parse_chat_agent_roster(raw.get("agentRoster"), "Fixture chat agent roster")?;
    if task_progress.chat_id != chat_id || agent_roster.chat_id != chat_id {
        return fail("Canonical chat progress fixtures must target the canonical Chat.");
    }
    if task_progress.epoch != agent_roster.epoch {
        return fail("Canonical chat progress fixtures must share one projection epoch.");
    }
    let mut events = Vec::new();
    for raw_event in raw_events {
        if let Some(event) = crate::sse::parse_stream_event(raw_event)? {
            events.push(event);
        }
    }
    crate::sse::assert_ordered_events(&events)?;
    let mut has_task = false;
    let mut has_agents = false;
    for event in &events {
        if event.terminal
            || !matches!(
                event.event_type,
                EventType::TaskUpdate | EventType::AgentsUpdate | EventType::AppControlsChanged
            )
            || event.stream_id != chat_id
        {
            return fail("Chat progress events must be nonterminal updates on the canonical Chat channel.");
        }
        match event.event_type {
            EventType::TaskUpdate => {
                has_task = true;
                let parsed = parse_task_progress(Some(&Value::Object(event.payload.clone())), "Chat progress event")?;
                if parsed != task_progress {
                    return fail("Chat progress events must carry the canonical projections.");
                }
            }
            EventType::AgentsUpdate => {
                has_agents = true;
                let parsed =
                    parse_chat_agent_roster(Some(&Value::Object(event.payload.clone())), "Chat progress event")?;
                if parsed != agent_roster {
                    return fail("Chat progress events must carry the canonical projections.");
                }
            }
            _ => {}
        }
    }
    if !has_task || !has_agents {
        return fail("Canonical chat progress events must include task and agent projections.");
    }
    Ok(events)
}

/// `parseAidenRemoteContractFixture`: validates the whole canonical fixture.
pub fn parse_aiden_remote_contract_fixture(raw: &Value) -> Result<ContractFixture, ProtoError> {
    // TS checks the revision-26 mobile simulator section before the chat's revision-28 visuals;
    // gate it here because `parse_contract_core` validates the chat (and its visuals) whole.
    if raw.get("mobileSimulators").is_some()
        && let Some(revision) = raw.get("contractRevision").and_then(Value::as_f64)
        && revision < f64::from(crate::bot::MOBILE_SIMULATORS_CONTRACT_REVISION)
    {
        return fail(format!(
            "Mobile simulator fixtures require contract revision {}.",
            crate::bot::MOBILE_SIMULATORS_CONTRACT_REVISION
        ));
    }
    let core = crate::contract::parse_contract_core(raw)?;
    let sections = parse_fixture_sections(raw)?;
    let bot = parse_bot_contract_fixture(raw)?;
    let stream_input = parse_stream_input_fixture(raw, &core)?;
    let chat_progress_events = parse_chat_progress_events(raw, &core.chat.id)?;
    let speech_status = raw.get("speechStatus").cloned().unwrap_or(Value::Null);
    let speech_transcription = raw.get("speechTranscription").cloned().unwrap_or(Value::Null);
    Ok(ContractFixture {
        protocol_version: PROTOCOL_VERSION,
        core,
        bot,
        sections,
        stream_input,
        speech_status,
        speech_transcription,
        chat_progress_events,
    })
}
