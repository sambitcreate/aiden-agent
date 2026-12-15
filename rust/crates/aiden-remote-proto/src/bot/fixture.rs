//! The Bot sections of `parseAidenRemoteContractFixture` (`main/services/aiden-remote-protocol.ts`).
//!
//! The sections that are not about Bots are read by [`crate::contract::parse_contract_core`].

use std::collections::HashSet;

use aiden_json::{Object, Value};

use crate::bot::session::{
    parse_bot_access_answer_receipt, parse_bot_access_answer_request, parse_bot_access_request, parse_bot_allowed_list,
    parse_bot_approval, parse_bot_handoff, parse_bot_handoff_answer_receipt, parse_bot_handoff_answer_request,
    parse_bot_handoff_open_on_mac_receipt, parse_bot_issue, parse_bot_issue_act_receipt, parse_bot_issue_act_request,
    parse_bot_memory, parse_bot_memory_edit_request, parse_bot_memory_edit_response, parse_bot_message_receipt,
    parse_bot_message_request, parse_bot_plan, parse_bot_plan_respond_receipt, parse_bot_plan_respond_request,
    parse_bot_question_answer_receipt, parse_bot_question_answer_request, parse_bot_routine_notification_list,
    parse_bot_routine_proposal_respond_request, parse_bot_routine_proposal_respond_result,
    parse_bot_routine_suggestion_list, parse_bot_session, parse_bot_session_entry, parse_bot_session_event,
    parse_bot_session_state_view,
};
use crate::bot::{
    BOT_ACCESS_REQUESTS_CONTRACT_REVISION, BOT_ACTIVITY_CONTRACT_REVISION, BOT_ALLOWED_CONTRACT_REVISION,
    BOT_ATTACHMENTS_CONTRACT_REVISION, BOT_HANDOFFS_CONTRACT_REVISION, BOT_IMAGES_CONTRACT_REVISION,
    BOT_ISSUES_CONTRACT_REVISION, BOT_PLANS_CONTRACT_REVISION, SPENDING_LIMITS_CONTRACT_REVISION, assert_exact_keys,
    assert_no_private_bot_wire_fields, parse_bot_access_update_request, parse_bot_access_view,
    parse_bot_avatar_metadata, parse_bot_avatar_upload_request, parse_bot_avatar_view, parse_bot_capability_catalog,
    parse_bot_chat_create_request, parse_bot_connection_request, parse_bot_connection_request_receipt,
    parse_bot_conversation_item, parse_bot_conversation_page, parse_bot_conversation_query, parse_bot_create_request,
    parse_bot_detail, parse_bot_identity_patch_request, parse_bot_list, parse_bot_preset_create_request,
    parse_bot_preset_create_result, parse_bot_preset_list, parse_bot_routine, parse_bot_routine_create_request,
    parse_bot_routine_list, parse_bot_routine_update_request, parse_bot_summary, parse_empty_request,
    parse_spending_summary,
};
use crate::contract::{parse_error_envelope, parse_legacy_non_negotiating, parse_skill_catalog};
use crate::dto::{self, ErrorEnvelope};
use crate::error::{ProtoError, fail};

/// `AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS`.
const BOT_MEMORY_EDIT_ERRORS: [(f64, &str); 3] =
    [(404.0, "memory_entry_not_found"), (422.0, "memory_over_budget"), (422.0, "memory_blocked")];

/// The Bot sections of `protocol/aiden-remote/v1/fixtures/contract.json`, parsed.
#[derive(Debug, Clone)]
pub struct BotContractFixture {
    /// `contractRevision`.
    pub contract_revision: u32,
    /// `botSummary`.
    pub bot_summary: Value,
    /// `botList`.
    pub bot_list: Value,
    /// `botDetail`.
    pub bot_detail: Value,
    /// `botAvatar`.
    pub bot_avatar: Value,
    /// `botCreate.request`.
    pub bot_create_request: Value,
    /// `botCreate.response`.
    pub bot_create_response: Value,
    /// `botIdentity.request`.
    pub bot_identity_request: Value,
    /// `botIdentity.response`.
    pub bot_identity_response: Value,
    /// `botConversation`.
    pub bot_conversation: Value,
    /// `botConversations`.
    pub bot_conversations: Value,
    /// `botConversationQuery`.
    pub bot_conversation_query: Value,
    /// `botChatCreate.request`.
    pub bot_chat_create_request: Value,
    /// `botChatCreate.response`.
    pub bot_chat_create_response: dto::ChatProjection,
    /// `botCapabilityCatalog`.
    pub bot_capability_catalog: Value,
    /// `botPolicy`.
    pub bot_policy: Value,
    /// `botPolicyUpdate.request`.
    pub bot_policy_update_request: Value,
    /// `botPolicyUpdate.response`.
    pub bot_policy_update_response: Value,
    /// `botAvatarMetadata`.
    pub bot_avatar_metadata: Value,
    /// `botSession`.
    pub bot_session: Value,
    /// `botSessionNeedsModel`.
    pub bot_session_needs_model: Value,
    /// `botSessionEvents`.
    pub bot_session_events: Vec<Value>,
    /// `botSessionCards`.
    pub bot_session_cards: Value,
    /// `botRoutines`.
    pub bot_routines: Value,
    /// `botPresets`.
    pub bot_presets: Value,
    /// `botMemory`.
    pub bot_memory: Value,
    /// `botRoutineSuggestions`.
    pub bot_routine_suggestions: Value,
    /// `botRoutineNotifications`.
    pub bot_routine_notifications: Value,
    /// `legacyNonNegotiating`.
    pub legacy_non_negotiating: Value,
    /// `chatSkills`.
    pub chat_skills: Value,
    /// `botAttachments` (revision 33).
    pub bot_attachments: Option<Value>,
    /// `botActivity` (revision 30).
    pub bot_activity: Option<Value>,
    /// `botHandoffs` (revision 37).
    pub bot_handoffs: Option<BotHandoffsFixture>,
    /// `botIssues` (revision 42).
    pub bot_issues: Option<BotIssuesFixture>,
    /// `botImages` (revision 45).
    pub bot_images: Option<BotImagesFixture>,
    /// `spending` (revision 47).
    pub spending: Option<SpendingFixture>,
    /// `botAccessRequests` (revision 55).
    pub bot_access_requests: Option<BotAccessRequestsFixture>,
    /// `botPlans` (revision 56).
    pub bot_plans: Option<BotPlansFixture>,
    /// `botAllowed` (revision 57).
    pub bot_allowed: Option<BotAllowedFixture>,
}

/// `AidenRemoteBotHandoffsFixture`.
#[derive(Debug, Clone)]
pub struct BotHandoffsFixture {
    /// The narrowed capability.
    pub capability: String,
    /// A hand-off that takes no note.
    pub no_note_handoff: Value,
    /// A hand-off done on the Mac.
    pub on_mac_handoff: Value,
    /// The waiting session.
    pub session: Value,
    /// Holder frames.
    pub events: Vec<Value>,
    /// `answer.request`: the outcome and the note.
    pub answer_request: (String, Option<String>),
    /// `answer.response`.
    pub answer_response: Value,
    /// `openOnMac.response`.
    pub open_on_mac_response: Value,
    /// `pause.response`.
    pub pause_response: Value,
    /// `unpause.response`.
    pub unpause_response: Value,
    /// The paused session, as a holder sees it.
    pub paused_session: Value,
    /// The paused summary.
    pub paused_summary: Value,
    /// The paused detail.
    pub paused_detail: Value,
    /// A holder's refusal.
    pub paused_error: ErrorEnvelope,
    /// What a device without the grant receives.
    pub legacy_session: Value,
    /// Legacy frames.
    pub legacy_events: Vec<Value>,
    /// The legacy paused session.
    pub legacy_paused_session: Value,
    /// The legacy paused summary.
    pub legacy_paused_summary: Value,
    /// A legacy device's refusal.
    pub legacy_paused_error: ErrorEnvelope,
}

/// `AidenRemoteBotIssuesFixture`.
#[derive(Debug, Clone)]
pub struct BotIssuesFixture {
    /// The narrowed capability.
    pub capability: String,
    /// A session with an open and a settled card.
    pub session: Value,
    /// Cards opening and settling.
    pub events: Vec<Value>,
    /// `act.request`.
    pub act_request: Value,
    /// `act.response`.
    pub act_response: Value,
    /// Nothing was open under that id.
    pub not_open: Value,
    /// A summary with `issueCount`.
    pub summary: Value,
    /// The phone-feed item for the Bot's card.
    pub notification: Value,
}

/// `AidenRemoteBotImagesFixture`.
#[derive(Debug, Clone)]
pub struct BotImagesFixture {
    /// The narrowed capability.
    pub capability: String,
    /// The shared image.
    pub entry: Value,
    /// The same entry for an older phone.
    pub legacy_entry: Value,
    /// Where its bytes are served.
    pub image_path: String,
}

/// `AidenRemoteSpendingFixture`.
#[derive(Debug, Clone)]
pub struct SpendingFixture {
    /// A chat's limit.
    pub chat: Value,
    /// The same limit, reached.
    pub chat_reached: Value,
    /// `chatAllowMore.response`.
    pub chat_allow_more: Value,
    /// A Bot's monthly limit.
    pub bot: Value,
    /// No limit.
    pub none: Value,
    /// A turn over its limit.
    pub refusal: ErrorEnvelope,
    /// Allow more with a stale revision.
    pub conflict: ErrorEnvelope,
}

/// `AidenRemoteBotAccessRequestsFixture`.
#[derive(Debug, Clone)]
pub struct BotAccessRequestsFixture {
    /// A folder request.
    pub folder: Value,
    /// A whole-Mac request.
    pub whole_mac: Value,
    /// The waiting session.
    pub session: Value,
    /// Holder frames.
    pub events: Vec<Value>,
    /// `answer.request.choice`.
    pub answer_request: String,
    /// `answer.response`.
    pub answer_response: Value,
    /// The expired refusal.
    pub expired: ErrorEnvelope,
    /// The `access_needed` card.
    pub issue: Value,
    /// What a device without the grant receives.
    pub legacy_session: Value,
    /// Legacy frames.
    pub legacy_events: Vec<Value>,
    /// The legacy settled session.
    pub legacy_settled_session: Value,
}

/// `AidenRemoteBotPlansFixture`.
#[derive(Debug, Clone)]
pub struct BotPlansFixture {
    /// A plan that waits.
    pub pending: Value,
    /// A plan at work.
    pub active: Value,
    /// A plan over a read-only folder.
    pub read_only_folder_plan: Value,
    /// The waiting session.
    pub session: Value,
    /// Holder frames.
    pub events: Vec<Value>,
    /// `respond.request.decision`.
    pub respond_request: String,
    /// `respond.response`.
    pub respond_response: Value,
    /// The expired refusal.
    pub expired: ErrorEnvelope,
    /// What a device without the grant receives.
    pub legacy_session: Value,
    /// Legacy frames.
    pub legacy_events: Vec<Value>,
}

/// `AidenRemoteBotAllowedFixture`.
#[derive(Debug, Clone)]
pub struct BotAllowedFixture {
    /// One page.
    pub list: Value,
    /// `paginated.firstPage`.
    pub first_page: Value,
    /// `paginated.nextPage`.
    pub next_page: Value,
    /// `paginated.afterRemove`.
    pub after_remove: Value,
    /// `paginated.afterRemoveNextPage`.
    pub after_remove_next_page: Value,
    /// `remove.response`.
    pub remove_response: Value,
    /// The refusal without the grant.
    pub denied: ErrorEnvelope,
    /// An approval with `alwaysCount`.
    pub approval: Value,
    /// The same without it.
    pub legacy_approval: Value,
    /// A request with `approvalCount`.
    pub access_request: Value,
    /// The same without it.
    pub legacy_access_request: Value,
}

const NULL: Value = Value::Null;

fn member<'a>(obj: &'a Object, key: &str) -> &'a Value {
    obj.get(key).unwrap_or(&NULL)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn record<'a>(value: &'a Value, message: &str) -> Result<&'a Object, ProtoError> {
    value.as_object().ok_or_else(|| ProtoError::new(message))
}

fn pair<'a>(value: &'a Value, label: &str) -> Result<(&'a Value, &'a Value), ProtoError> {
    let obj = record(value, &format!("{label} fixture must be an object."))?;
    assert_exact_keys(obj, &["request", "response"], &format!("{label} fixture"))?;
    Ok((member(obj, "request"), member(obj, "response")))
}

fn events(value: &Value, message: &str) -> Result<Vec<Value>, ProtoError> {
    let Some(items) = value.as_array() else { return fail(message) };
    items.iter().map(parse_bot_session_event).collect()
}

fn capability(obj: &Object, allowed: &str, label: &str) -> Result<String, ProtoError> {
    match obj.get("capability").and_then(Value::as_str) {
        Some(value) if value == allowed => Ok(value.to_owned()),
        _ => fail(format!("{label} is invalid.")),
    }
}

/// The session a `snapshot` frame carries.
fn snapshot_session(event: &Value) -> Option<&Value> {
    (text(event, "type") == Some("snapshot")).then(|| event.get("payload").and_then(|p| p.get("session"))).flatten()
}

fn validate_selection_against_catalog(
    selection: &Object,
    catalog: &Object,
    label: &str,
    require_availability: bool,
) -> Result<(), ProtoError> {
    let check_ids =
        |field: &str, catalog_field: &str, opt_label: &str, allow_disabled_skills: bool| -> Result<(), ProtoError> {
            let ids = selection.get(field).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let opts = catalog.get(catalog_field).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            for id in ids {
                let id_str = id.as_str().unwrap_or("");
                let Some(opt) = opts.iter().find(|o| o.get("id").and_then(Value::as_str) == Some(id_str)) else {
                    return fail(format!("{label} contains an unknown {opt_label}."));
                };
                let avail = opt.get("available").and_then(Value::as_bool).unwrap_or(false) || allow_disabled_skills;
                if require_availability && !avail {
                    return fail(format!("{label} contains an unavailable {opt_label}."));
                }
            }
            Ok(())
        };
    let skills_disabled = catalog.get("skillsEnabled").and_then(Value::as_bool) == Some(false);
    check_ids("fileScopeIds", "fileScopes", "file scope", false)?;
    check_ids("connectionIds", "connections", "connection", false)?;
    check_ids("skillIds", "skills", "skill", skills_disabled)?;
    check_ids("otherCapabilityIds", "otherCapabilities", "capability", false)?;
    if require_availability
        && selection.get("shellEnabled").and_then(Value::as_bool) == Some(true)
        && catalog.get("shellAvailable").and_then(Value::as_bool) != Some(true)
    {
        return fail(format!("{label} enables unavailable shell access."));
    }
    let provider_id = selection.get("providerId").and_then(Value::as_str).unwrap_or("");
    let model_id = selection.get("modelId").and_then(Value::as_str).unwrap_or("");
    let providers = catalog.get("providers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let Some(provider) = providers.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(provider_id)) else {
        return fail(format!("{label} contains an unknown provider."));
    };
    if require_availability && provider.get("available").and_then(Value::as_bool) != Some(true) {
        return fail(format!("{label} contains an unavailable provider."));
    }
    let models = provider.get("models").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let Some(model) = models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(model_id)) else {
        return fail(format!("{label} contains an unknown provider model."));
    };
    if require_availability && model.get("available").and_then(Value::as_bool) != Some(true) {
        return fail(format!("{label} contains an unavailable provider model."));
    }
    Ok(())
}

fn assert_available_chat_model(
    provider_id: Option<&str>,
    model_id: Option<&str>,
    catalog: &Object,
    label: &str,
) -> Result<(), ProtoError> {
    match (provider_id, model_id) {
        (None, None) => Ok(()),
        (Some(pid), Some(mid)) => {
            let providers = catalog.get("providers").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let Some(provider) = providers.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(pid)) else {
                return fail(format!("{label} contains an unknown or unavailable provider."));
            };
            if provider.get("available").and_then(Value::as_bool) != Some(true) {
                return fail(format!("{label} contains an unknown or unavailable provider."));
            }
            let models = provider.get("models").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let Some(model) = models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(mid)) else {
                return fail(format!("{label} contains an unknown or unavailable provider model."));
            };
            if model.get("available").and_then(Value::as_bool) != Some(true) {
                return fail(format!("{label} contains an unknown or unavailable provider model."));
            }
            Ok(())
        }
        _ => fail(format!("{label} providerId and modelId must be supplied together.")),
    }
}

fn selections_equal(left: &Object, right: &Object) -> bool {
    let arr_eq = |key: &str| -> bool {
        let l: HashSet<&str> = left
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let r: HashSet<&str> = right
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        l == r
    };
    left.get("providerId") == right.get("providerId")
        && left.get("modelId") == right.get("modelId")
        && left.get("shellEnabled") == right.get("shellEnabled")
        && arr_eq("fileScopeIds")
        && arr_eq("connectionIds")
        && arr_eq("skillIds")
        && arr_eq("otherCapabilityIds")
}

fn summaries_equal(left: &Value, right: &Value) -> bool {
    for key in ["id", "name", "purpose", "avatar", "health", "createdAt", "updatedAt", "revision"] {
        if left.get(key) != right.get(key) {
            return false;
        }
    }
    true
}

fn assert_access_request_matches_view(request: &Value, view: &Value, label: &str) -> Result<(), ProtoError> {
    if request.get("accessMode") != view.get("accessMode") {
        return fail(format!("{label} request and response access modes do not agree."));
    }
    if text(request, "accessMode") == Some("custom") {
        let agree =
            match (request.get("custom").and_then(Value::as_object), view.get("custom").and_then(Value::as_object)) {
                (Some(left), Some(right)) => selections_equal(left, right),
                _ => false,
            };
        if !agree {
            return fail(format!("{label} request and response Custom selections do not agree."));
        }
    }
    Ok(())
}

fn access_views_equal(left: &Value, right: &Value) -> bool {
    ["botId", "revision", "policyEpoch", "summary", "accessMode"].iter().all(|key| left.get(key) == right.get(key))
        && match (left.get("custom").and_then(Value::as_object), right.get("custom").and_then(Value::as_object)) {
            (Some(left), Some(right)) => selections_equal(left, right),
            (None, None) => true,
            _ => false,
        }
}

fn parse_bot_images_fixture(value: &Value) -> Result<BotImagesFixture, ProtoError> {
    let obj = record(value, "Bot images fixture must be an object.")?;
    assert_exact_keys(obj, &["capability", "entry", "legacyEntry", "imagePath"], "Bot images fixture")?;
    let capability = capability(obj, "bot:images", "Bot images fixture capability")?;
    let entry = parse_bot_session_entry(member(obj, "entry"))?;
    if text(&entry, "type") != Some("shared_image") {
        return fail("Bot images fixture entry must be a shared image.");
    }
    let legacy_entry = parse_bot_session_entry(member(obj, "legacyEntry"))?;
    if text(&legacy_entry, "type") != Some("message")
        || text(&legacy_entry, "role") != Some("assistant")
        || legacy_entry.get("id") != entry.get("id")
    {
        return fail("Bot images fixture legacyEntry must be the same entry as an assistant message.");
    }
    let image_path = obj.get("imagePath").and_then(Value::as_str).filter(|path| {
        let token = |part: &str, max: usize| {
            (1..=max).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        };
        path.strip_prefix("/bots/")
            .and_then(|rest| rest.split_once("/session/images/"))
            .is_some_and(|(bot, id)| token(bot, 160) && token(id, 128) && text(&entry, "id") == Some(id))
    });
    let Some(image_path) = image_path else {
        return fail("Bot images fixture imagePath must name the entry.");
    };
    Ok(BotImagesFixture { capability, entry, legacy_entry, image_path: image_path.to_owned() })
}

fn parse_bot_allowed_fixture(value: &Value) -> Result<BotAllowedFixture, ProtoError> {
    let obj = record(value, "Bot allowed fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &[
            "capability",
            "list",
            "paginated",
            "remove",
            "denied",
            "approval",
            "legacyApproval",
            "accessRequest",
            "legacyAccessRequest",
        ],
        "Bot allowed fixture",
    )?;
    let (Some("bot:allowed"), Some(pages), Some(remove)) = (
        obj.get("capability").and_then(Value::as_str),
        member(obj, "paginated").as_object(),
        member(obj, "remove").as_object(),
    ) else {
        return fail("Invalid Bot allowed fixture.");
    };
    assert_exact_keys(pages, &["firstPage", "nextPage", "afterRemove", "afterRemoveNextPage"], "Bot allowed pages")?;
    assert_exact_keys(remove, &["request", "response"], "Bot allowed remove fixture")?;
    parse_empty_request(member(remove, "request"), "Bot allowed remove")?;
    let fixture = BotAllowedFixture {
        list: parse_bot_allowed_list(member(obj, "list"))?,
        first_page: parse_bot_allowed_list(member(pages, "firstPage"))?,
        next_page: parse_bot_allowed_list(member(pages, "nextPage"))?,
        after_remove: parse_bot_allowed_list(member(pages, "afterRemove"))?,
        after_remove_next_page: parse_bot_allowed_list(member(pages, "afterRemoveNextPage"))?,
        remove_response: parse_bot_allowed_list(member(remove, "response"))?,
        denied: parse_error_envelope(obj.get("denied"), "Bot allowed refusal")?,
        approval: parse_bot_approval(member(obj, "approval"))?,
        legacy_approval: parse_bot_approval(member(obj, "legacyApproval"))?,
        access_request: parse_bot_access_request(member(obj, "accessRequest"))?,
        legacy_access_request: parse_bot_access_request(member(obj, "legacyAccessRequest"))?,
    };
    if fixture.denied.error.code.as_str() != "capability_denied"
        || fixture.approval.get("alwaysCount").is_none()
        || fixture.access_request.get("approvalCount").is_none()
        || fixture.legacy_approval.get("alwaysCount").is_some()
        || fixture.legacy_access_request.get("approvalCount").is_some()
    {
        return fail("Bot allowed fixture capability fields are invalid.");
    }
    Ok(fixture)
}

fn parse_bot_plans_fixture(value: &Value) -> Result<BotPlansFixture, ProtoError> {
    let obj = record(value, "Bot plan fixtures must be an object.")?;
    assert_exact_keys(
        obj,
        &["capability", "pending", "active", "readOnlyFolderPlan", "session", "events", "respond", "expired", "legacy"],
        "Bot plan fixtures",
    )?;
    let (Some("bot:plans"), Some(respond), Some(legacy)) = (
        obj.get("capability").and_then(Value::as_str),
        member(obj, "respond").as_object(),
        member(obj, "legacy").as_object(),
    ) else {
        return fail("Invalid Bot plan fixtures.");
    };
    assert_exact_keys(respond, &["request", "response"], "Bot plan response fixture")?;
    assert_exact_keys(legacy, &["session", "events"], "Bot plan legacy fixture")?;
    let fixture = BotPlansFixture {
        pending: parse_bot_plan(member(obj, "pending"))?,
        active: parse_bot_plan(member(obj, "active"))?,
        read_only_folder_plan: parse_bot_plan(member(obj, "readOnlyFolderPlan"))?,
        session: parse_bot_session(member(obj, "session"))?,
        events: events(member(obj, "events"), "Bot plan events must be an array.")?,
        respond_request: parse_bot_plan_respond_request(member(respond, "request"))?.to_owned(),
        respond_response: parse_bot_plan_respond_receipt(member(respond, "response"))?,
        expired: parse_error_envelope(obj.get("expired"), "Bot plan expired")?,
        legacy_session: parse_bot_session(member(legacy, "session"))?,
        legacy_events: events(member(legacy, "events"), "Bot plan events must be an array.")?,
    };
    if text(&fixture.read_only_folder_plan, "status") != Some("pending")
        || text(&fixture.pending, "status") != Some("pending")
        || text(&fixture.active, "status") != Some("active")
        || fixture.session.get("plan") != Some(&fixture.pending)
        || fixture.expired.error.code.as_str() != "plan_expired"
    {
        return fail("Bot plan fixture status is invalid.");
    }
    if fixture.legacy_session.get("plan").is_some()
        || fixture.legacy_events.iter().any(|event| {
            text(event, "type") == Some("plan") || snapshot_session(event).is_some_and(|s| s.get("plan").is_some())
        })
    {
        return fail("Legacy Bot plans must not carry holder fields or frames.");
    }
    Ok(fixture)
}

fn parse_bot_access_requests_fixture(value: &Value) -> Result<BotAccessRequestsFixture, ProtoError> {
    let obj = record(value, "Bot access fixtures must be an object.")?;
    assert_exact_keys(
        obj,
        &["capability", "folder", "wholeMac", "session", "events", "answer", "expired", "issue", "legacy"],
        "Bot access fixtures",
    )?;
    let (Some("bot:access-requests"), Some(answer), Some(legacy)) = (
        obj.get("capability").and_then(Value::as_str),
        member(obj, "answer").as_object(),
        member(obj, "legacy").as_object(),
    ) else {
        return fail("Invalid Bot access fixtures.");
    };
    assert_exact_keys(answer, &["request", "response"], "Bot access answer fixture")?;
    assert_exact_keys(legacy, &["session", "events", "settledSession"], "Bot access legacy fixture")?;
    let fixture = BotAccessRequestsFixture {
        folder: parse_bot_access_request(member(obj, "folder"))?,
        whole_mac: parse_bot_access_request(member(obj, "wholeMac"))?,
        session: parse_bot_session(member(obj, "session"))?,
        events: events(member(obj, "events"), "Bot access fixture events must be an array.")?,
        answer_request: parse_bot_access_answer_request(member(answer, "request"))?.to_owned(),
        answer_response: parse_bot_access_answer_receipt(member(answer, "response"))?,
        expired: parse_error_envelope(obj.get("expired"), "Bot access expired")?,
        issue: parse_bot_issue(member(obj, "issue"))?,
        legacy_session: parse_bot_session(member(legacy, "session"))?,
        legacy_events: events(member(legacy, "events"), "Bot access fixture events must be an array.")?,
        legacy_settled_session: parse_bot_session(member(legacy, "settledSession"))?,
    };
    if text(&fixture.folder, "target") != Some("folder")
        || text(&fixture.whole_mac, "target") != Some("whole_mac")
        || fixture.session.get("accessRequest") != Some(&fixture.folder)
    {
        return fail("Bot access fixture targets must match the waiting session.");
    }
    if fixture.expired.error.code.as_str() != "access_request_expired"
        || text(&fixture.issue, "kind") != Some("access_needed")
    {
        return fail("Bot access fixture requires its capability vocabulary.");
    }
    let carries_holder_fields = |session: &Value| {
        session.get("accessRequest").is_some()
            || session.get("issues").and_then(Value::as_array).is_some_and(|issues| {
                issues.iter().any(|issue| {
                    text(issue, "kind") == Some("access_needed")
                        || issue.get("actions").and_then(Value::as_array).is_some_and(|actions| {
                            actions.iter().any(|action| text(action, "kind") == Some("allow_folder"))
                        })
                })
            })
    };
    if [&fixture.legacy_session, &fixture.legacy_settled_session]
        .into_iter()
        .chain(fixture.legacy_events.iter().filter_map(snapshot_session))
        .any(carries_holder_fields)
    {
        return fail("Legacy Bot access fixtures must not carry holder fields.");
    }
    if fixture.legacy_events.iter().any(|event| text(event, "type") == Some("access_request")) {
        return fail("Legacy Bot access fixtures must not carry access_request frames.");
    }
    Ok(fixture)
}

fn parse_bot_handoffs_fixture(value: &Value) -> Result<BotHandoffsFixture, ProtoError> {
    let obj = record(value, "Bot hand-offs fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &[
            "capability",
            "noNoteHandoff",
            "onMacHandoff",
            "session",
            "events",
            "answer",
            "openOnMac",
            "pause",
            "unpause",
            "pausedSession",
            "pausedSummary",
            "pausedDetail",
            "pausedError",
            "legacy",
        ],
        "Bot hand-offs fixture",
    )?;
    let capability = capability(obj, "bot:handoffs", "Bot hand-offs fixture capability")?;
    let no_note_handoff = parse_bot_handoff(member(obj, "noNoteHandoff"))?;
    if no_note_handoff.get("takesNote") != Some(&Value::Bool(false)) {
        return fail("Bot hand-offs fixture noNoteHandoff must take no note.");
    }
    let on_mac_handoff = parse_bot_handoff(member(obj, "onMacHandoff"))?;
    if on_mac_handoff.get("onMac") != Some(&Value::Bool(true)) {
        return fail("Bot hand-offs fixture onMacHandoff must be on the Mac.");
    }
    if member(obj, "events").as_array().is_none() {
        return fail("Bot hand-offs fixture events must be an array.");
    }
    let (answer_request, answer_response) = pair(member(obj, "answer"), "Bot hand-off answer")?;
    let (open_request, open_response) = pair(member(obj, "openOnMac"), "Bot hand-off open-on-Mac")?;
    let (pause_request, pause_response) = pair(member(obj, "pause"), "Bot pause")?;
    let unpause = record(member(obj, "unpause"), "Bot unpause fixture must be an object.")?;
    assert_exact_keys(unpause, &["response"], "Bot unpause fixture")?;
    let session = parse_bot_session(member(obj, "session"))?;
    if session.get("handoff").is_none() {
        return fail("Bot hand-offs fixture session must wait on a hand-off.");
    }
    let paused_session = parse_bot_session(member(obj, "pausedSession"))?;
    if text(&paused_session, "state") != Some("paused") || paused_session.get("handoff").is_none() {
        return fail("Bot hand-offs fixture pausedSession must be paused, as a holder sees it.");
    }
    let paused_summary = parse_bot_summary(member(obj, "pausedSummary"))?;
    let paused_detail = parse_bot_detail(member(obj, "pausedDetail"))?;
    if [&paused_summary, &paused_detail].iter().any(|view| view.get("paused") != Some(&Value::Bool(true))) {
        return fail("Bot hand-offs fixture paused summary and detail must be paused.");
    }
    let paused_error = parse_error_envelope(obj.get("pausedError"), "Bot hand-offs fixture pausedError")?;
    if paused_error.error.code.as_str() != "bot_paused" {
        return fail("A holder's paused refusal must be bot_paused.");
    }
    let legacy = record(member(obj, "legacy"), "Bot hand-offs legacy fixture must be an object.")?;
    assert_exact_keys(
        legacy,
        &["session", "events", "pausedSession", "pausedSummary", "pausedError"],
        "Bot hand-offs legacy fixture",
    )?;
    if member(legacy, "events").as_array().is_none() {
        return fail("Bot hand-offs legacy events must be an array.");
    }
    let legacy_session = parse_bot_session(member(legacy, "session"))?;
    let legacy_events = events(member(legacy, "events"), "Bot hand-offs legacy events must be an array.")?;
    let legacy_paused_session = parse_bot_session(member(legacy, "pausedSession"))?;
    let legacy_paused_summary = parse_bot_summary(member(legacy, "pausedSummary"))?;
    let legacy_paused_error = parse_error_envelope(legacy.get("pausedError"), "Bot hand-offs legacy pausedError")?;
    // A device without `bot:handoffs` never sees a revision-37 word.
    let holder_session = |session: &Value| session.get("handoff").is_some() || text(session, "state") == Some("paused");
    if holder_session(&legacy_session) || holder_session(&legacy_paused_session) {
        return fail("A legacy Bot session must not carry hand-off or paused fields.");
    }
    if legacy_events.iter().any(|event| {
        text(event, "type") == Some("handoff")
            || (text(event, "type") == Some("state")
                && event.get("payload").and_then(|payload| text(payload, "state")) == Some("paused"))
            || snapshot_session(event).is_some_and(holder_session)
    }) {
        return fail("Legacy Bot session frames must not carry hand-off or paused frames.");
    }
    if legacy_paused_summary.get("paused").is_some() || text(&legacy_paused_summary, "sessionState") == Some("paused") {
        return fail("A legacy Bot summary must not carry paused fields.");
    }
    if legacy_paused_error.error.code.as_str() != "operation_stale" {
        return fail("A legacy device's paused refusal must be operation_stale.");
    }
    parse_empty_request(open_request, "Bot hand-off open-on-Mac request")?;
    parse_empty_request(pause_request, "Bot pause request")?;
    Ok(BotHandoffsFixture {
        capability,
        no_note_handoff,
        on_mac_handoff,
        session,
        events: events(member(obj, "events"), "Bot hand-offs fixture events must be an array.")?,
        answer_request: parse_bot_handoff_answer_request(answer_request)?,
        answer_response: parse_bot_handoff_answer_receipt(answer_response)?,
        open_on_mac_response: parse_bot_handoff_open_on_mac_receipt(open_response)?,
        pause_response: parse_bot_session_state_view(pause_response)?,
        unpause_response: parse_bot_session_state_view(member(unpause, "response"))?,
        paused_session,
        paused_summary,
        paused_detail,
        paused_error,
        legacy_session,
        legacy_events,
        legacy_paused_session,
        legacy_paused_summary,
        legacy_paused_error,
    })
}

fn parse_bot_issues_fixture(value: &Value) -> Result<BotIssuesFixture, ProtoError> {
    let obj = record(value, "Bot issues fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &["capability", "session", "events", "act", "notOpen", "summary", "notification"],
        "Bot issues fixture",
    )?;
    let capability = capability(obj, "bot:issues", "Bot issues fixture capability")?;
    let session = parse_bot_session(member(obj, "session"))?;
    let issues = session.get("issues").and_then(Value::as_array).cloned().unwrap_or_default();
    if issues.is_empty() {
        return fail("Bot issues fixture session must carry its cards.");
    }
    let (settled, open): (Vec<&Value>, Vec<&Value>) =
        issues.iter().partition(|issue| issue.get("resolved") == Some(&Value::Bool(true)));
    if open.is_empty() || settled.is_empty() {
        return fail("Bot issues fixture session must carry an open and a settled card.");
    }
    // A card that only the Mac can answer keeps its title and body but no action.
    if !open.iter().any(|issue| issue.get("actions").and_then(Value::as_array).is_some_and(|a| a.is_empty())) {
        return fail("Bot issues fixture session must carry a card with no phone action.");
    }
    let events = events(member(obj, "events"), "Bot issues fixture events must be an array.")?;
    if !events.iter().any(|event| text(event, "type") == Some("issues")) {
        return fail("Bot issues fixture events must carry an issues frame.");
    }
    let (act_request, act_response) = pair(member(obj, "act"), "Bot issue act")?;
    let summary = parse_bot_summary(member(obj, "summary"))?;
    if !summary.get("issueCount").and_then(Value::as_f64).is_some_and(|count| count >= 1.0) {
        return fail("Bot issues fixture summary must carry a positive issueCount.");
    }
    let notification = parse_bot_routine_notification_list(member(obj, "notification"))?;
    if !notification
        .get("notifications")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| text(item, "kind") == Some("issue")))
    {
        return fail("Bot issues fixture notification must carry an issue item.");
    }
    Ok(BotIssuesFixture {
        capability,
        session,
        events,
        act_request: parse_bot_issue_act_request(act_request)?,
        act_response: parse_bot_issue_act_receipt(act_response)?,
        not_open: parse_bot_issue_act_receipt(member(obj, "notOpen"))?,
        summary,
        notification,
    })
}

fn parse_bot_attachments_fixture(value: &Value) -> Result<(), ProtoError> {
    let obj = record(value, "Bot attachments fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &["note", "imageUpload", "textUpload", "send", "attachmentsOnly", "rejectedSends"],
        "Bot attachments fixture",
    )?;
    let (request, response) = pair(member(obj, "send"), "Bot attachments send")?;
    parse_bot_message_request(request, true, true)?;
    parse_bot_message_receipt(response)?;
    parse_bot_message_request(member(obj, "attachmentsOnly"), true, true)?;
    Ok(())
}

fn parse_bot_activity_fixture(value: &Value) -> Result<(), ProtoError> {
    let obj = record(value, "Bot activity fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &[
            "phases",
            "thinkingKeeps",
            "app",
            "elapsed",
            "session",
            "events",
            "entryEvent",
            "detail",
            "identityPatch",
            "send",
        ],
        "Bot activity fixture",
    )?;
    if member(obj, "events").as_array().is_none() {
        return fail("Bot activity fixture events must be an array.");
    }
    let (patch_request, patch_response) = pair(member(obj, "identityPatch"), "Bot activity identity patch")?;
    let (send_request, send_response) = pair(member(obj, "send"), "Bot activity send")?;
    parse_bot_session(member(obj, "session"))?;
    events(member(obj, "events"), "Bot activity fixture events must be an array.")?;
    parse_bot_session_event(member(obj, "entryEvent"))?;
    parse_bot_detail(member(obj, "detail"))?;
    parse_bot_identity_patch_request(patch_request, true, false)?;
    parse_bot_detail(patch_response)?;
    parse_bot_message_request(send_request, true, false)?;
    parse_bot_message_receipt(send_response)?;
    Ok(())
}

fn parse_spending_fixture(value: &Value) -> Result<SpendingFixture, ProtoError> {
    let obj = record(value, "Spending fixture must be an object.")?;
    assert_exact_keys(
        obj,
        &["chat", "chatReached", "chatAllowMore", "bot", "none", "refusal", "conflict"],
        "Spending fixture",
    )?;
    let (allow_request, allow_response) = pair(member(obj, "chatAllowMore"), "Spending Allow more")?;
    if !allow_request.as_object().is_some_and(Object::is_empty) {
        return fail("Allow more takes an empty object.");
    }
    let fixture = SpendingFixture {
        chat: parse_spending_summary(member(obj, "chat"))?,
        chat_reached: parse_spending_summary(member(obj, "chatReached"))?,
        chat_allow_more: parse_spending_summary(allow_response)?,
        bot: parse_spending_summary(member(obj, "bot"))?,
        none: parse_spending_summary(member(obj, "none"))?,
        refusal: parse_error_envelope(obj.get("refusal"), "Spending refusal")?,
        conflict: parse_error_envelope(obj.get("conflict"), "Spending conflict")?,
    };
    let spending_text = |view: &Value, key: &str| view.get("spending").and_then(|s| text(s, key)).map(str::to_owned);
    if spending_text(&fixture.chat_reached, "state").as_deref() != Some("reached") {
        return fail("chatReached must be reached.");
    }
    if spending_text(&fixture.bot, "period").as_deref() != Some("month") {
        return fail("The Bot fixture must be a month.");
    }
    if fixture.none.get("spending") != Some(&Value::Null) {
        return fail("The none fixture has no limit.");
    }
    // An older phone shows the refusal as it shows a paused Bot's: no new error code.
    if fixture.refusal.error.code.as_str() != "operation_stale" {
        return fail("A spending refusal must be operation_stale.");
    }
    let current_revision = member(obj, "conflict")
        .get("error")
        .and_then(|error| error.get("details"))
        .and_then(|details| text(details, "currentRevision"));
    if fixture.conflict.error.code.as_str() != "revision_conflict" || current_revision.is_none_or(str::is_empty) {
        return fail("A spending conflict must be revision_conflict with currentRevision.");
    }
    Ok(fixture)
}

/// An optional section: absent in an older fixture, refused before its revision.
fn gated<T>(
    obj: &Object,
    key: &str,
    revision: u32,
    minimum: u32,
    refusal: &str,
    parse: impl FnOnce(&Value) -> Result<T, ProtoError>,
) -> Result<Option<T>, ProtoError> {
    match obj.get(key) {
        None => Ok(None),
        Some(_) if revision < minimum => fail(format!("{refusal} {minimum}.")),
        Some(value) => parse(value).map(Some),
    }
}

/// The Bot half of `parseAidenRemoteContractFixture`: every Bot section, and the agreements
/// between them.
pub fn parse_bot_contract_fixture(raw: &Value) -> Result<BotContractFixture, ProtoError> {
    let obj = record(raw, "Aiden Remote contract fixture must be an object.")?;
    assert_no_private_bot_wire_fields(raw)?;
    let Some(contract_revision) = aiden_shared::js::safe_integer(obj.get("contractRevision"))
        .filter(|revision| (0.0..=f64::from(u32::MAX)).contains(revision))
        .map(|revision| revision as u32)
    else {
        return fail("Aiden Remote fixture field contractRevision must be a safe integer.");
    };
    if contract_revision < 12 {
        return fail("The canonical progress fixture requires contractRevision 12 or newer.");
    }
    let chat = dto::parse_chat_projection_labelled(member(obj, "chat"), "Fixture Chat response")?;
    let bot_summary = parse_bot_summary(member(obj, "botSummary"))?;
    let bot_list = parse_bot_list(member(obj, "botList"))?;
    let bot_detail = parse_bot_detail(member(obj, "botDetail"))?;
    let bot_avatar = parse_bot_avatar_view(member(obj, "botAvatar"))?;
    let (request, response) = pair(member(obj, "botCreate"), "Bot create")?;
    let bot_create_request = parse_bot_create_request(request)?;
    let bot_create_response = parse_bot_detail(response)?;
    let (request, response) = pair(member(obj, "botIdentity"), "Bot identity")?;
    let bot_identity_request = parse_bot_identity_patch_request(request, false, false)?;
    let bot_identity_response = parse_bot_detail(response)?;
    let bot_conversation = parse_bot_conversation_item(member(obj, "botConversation"))?;
    let bot_conversations = parse_bot_conversation_page(member(obj, "botConversations"))?;
    let bot_conversation_query = parse_bot_conversation_query(member(obj, "botConversationQuery"))?;
    let (request, response) = pair(member(obj, "botChatCreate"), "Bot chat create")?;
    let bot_chat_create_request = parse_bot_chat_create_request(request)?;
    let bot_chat_create_response = dto::parse_chat_projection_labelled(response, "Bot chat create response")?;
    let bot_capability_catalog = parse_bot_capability_catalog(member(obj, "botCapabilityCatalog"))?;
    let bot_policy = parse_bot_access_view(member(obj, "botPolicy"))?;
    let (request, response) = pair(member(obj, "botPolicyUpdate"), "Bot policy update")?;
    let bot_policy_update_request = parse_bot_access_update_request(request)?;
    let bot_policy_update_response = parse_bot_access_view(response)?;

    let bot_session = parse_bot_session(member(obj, "botSession"))?;
    let bot_session_needs_model = parse_bot_session(member(obj, "botSessionNeedsModel"))?;
    if text(&bot_session_needs_model, "state") != Some("needs_model") {
        return fail("Bot needs-model session fixture must report needs_model.");
    }
    let bot_session_events = events(member(obj, "botSessionEvents"), "Bot session events fixture must be an array.")?;
    let (request, response) = pair(member(obj, "botSessionSend"), "Bot session send")?;
    parse_bot_message_request(request, false, false)?;
    parse_bot_message_receipt(response)?;
    let (request, response) = pair(member(obj, "botSessionResume"), "Bot session resume")?;
    parse_empty_request(request, "Bot resume request")?;
    parse_bot_session_state_view(response)?;
    let (request, response) = pair(member(obj, "botSessionDismiss"), "Bot session dismiss")?;
    parse_empty_request(request, "Bot dismiss request")?;
    parse_bot_session_state_view(response)?;
    let (request, response) = pair(member(obj, "botSessionQuestionAnswer"), "Bot question answer")?;
    parse_bot_question_answer_request(request)?;
    parse_bot_question_answer_receipt(response)?;
    let bot_routines = parse_bot_routine_list(member(obj, "botRoutines"))?;
    let (request, response) = pair(member(obj, "botRoutineCreate"), "Bot routine create")?;
    parse_bot_routine_create_request(request)?;
    let routine_created = parse_bot_routine(response)?;
    let (request, response) = pair(member(obj, "botRoutineUpdate"), "Bot routine update")?;
    let routine_patch = parse_bot_routine_update_request(request)?;
    let routine_updated = parse_bot_routine(response)?;
    let (request, response) = pair(member(obj, "botConnectionRequest"), "Bot connection request")?;
    let connection_plugin = parse_bot_connection_request(request)?;
    let connection_receipt = parse_bot_connection_request_receipt(response)?;
    let bot_presets = parse_bot_preset_list(member(obj, "botPresets"))?;
    let (request, response) = pair(member(obj, "botPresetCreate"), "Bot preset create")?;
    let preset_id = parse_bot_preset_create_request(request)?;
    parse_bot_preset_create_result(response)?;
    let lists_id = |list: &Value, key: &str, id: Option<&str>| {
        list.get(key).and_then(Value::as_array).is_some_and(|items| items.iter().any(|item| text(item, "id") == id))
    };
    if text(&connection_receipt, "pluginId") != Some(connection_plugin.as_str())
        || !lists_id(&bot_presets, "presets", Some(preset_id.as_str()))
        || !lists_id(&bot_routines, "routines", text(&routine_created, "id"))
        || routine_patch.get("enabled").is_some_and(|enabled| routine_updated.get("enabled") != Some(enabled))
    {
        return fail("Canonical Bot rev-26 fixtures do not agree.");
    }
    let bot_memory = parse_bot_memory(member(obj, "botMemory"))?;
    let edit = record(member(obj, "botMemoryEdit"), "Bot memory edit fixture must be an object.")?;
    assert_exact_keys(edit, &["request", "response", "errors"], "Bot memory edit fixture")?;
    let Some(errors) = edit.get("errors").and_then(Value::as_array) else {
        return fail("Bot memory edit fixture errors must be an array.");
    };
    let memory_request = parse_bot_memory_edit_request(member(edit, "request"))?;
    let memory_response = parse_bot_memory_edit_response(member(edit, "response"))?;
    for error in errors {
        let error = record(error, "Bot memory edit fixture error must be an object.")?;
        assert_exact_keys(error, &["status", "code"], "Bot memory edit fixture error")?;
        let status = error.get("status").and_then(Value::as_f64);
        let code = error.get("code").and_then(Value::as_str);
        if !BOT_MEMORY_EDIT_ERRORS.iter().any(|known| Some(known.0) == status && Some(known.1) == code) {
            return fail("Bot memory edit fixture error is not a documented error.");
        }
    }
    let (request, response) = pair(member(obj, "botRoutineProposalRespond"), "Bot routine proposal respond")?;
    let proposal_decision = parse_bot_routine_proposal_respond_request(request)?;
    let proposal_result = parse_bot_routine_proposal_respond_result(response)?;
    let bot_routine_suggestions = parse_bot_routine_suggestion_list(member(obj, "botRoutineSuggestions"))?;
    let bot_routine_notifications = parse_bot_routine_notification_list(member(obj, "botRoutineNotifications"))?;
    let bot_session_cards = parse_bot_session(member(obj, "botSessionCards"))?;
    if let Some(edit) = memory_request.get("edit").filter(|edit| text(edit, "kind") == Some("replace")) {
        let applied = text(edit, "target")
            .and_then(|target| memory_response.get("view").and_then(|view| view.get(target)))
            .and_then(|half| half.get("entries"))
            .and_then(Value::as_array)
            .is_some_and(|entries| entries.iter().any(|entry| entry.get("text") == edit.get("text")));
        if !applied {
            return fail("Bot memory edit response does not apply the requested edit.");
        }
    }
    if (proposal_decision == "accept") != (text(&proposal_result, "status") == Some("accepted")) {
        return fail("Bot routine proposal response does not apply the requested decision.");
    }
    let (request, response) = pair(member(obj, "botAvatarUpload"), "Bot avatar upload")?;
    parse_bot_avatar_upload_request(request)?;
    let avatar_upload_response = parse_bot_avatar_metadata(response)?;
    let bot_avatar_metadata = parse_bot_avatar_metadata(member(obj, "botAvatarMetadata"))?;

    let instance_id = member(obj, "pairingBootstrap").get("instanceId").and_then(Value::as_str);
    let legacy_non_negotiating =
        parse_legacy_non_negotiating(member(obj, "legacyNonNegotiating"), instance_id.unwrap_or_default())?;
    let chat_skills = parse_skill_catalog(member(obj, "chatSkills"), "Fixture skill catalog")?;
    if chat_skills.get("skills").and_then(Value::as_array).is_none_or(|skills| skills.is_empty()) {
        return fail("Canonical skill catalog fixture must list at least one skill.");
    }

    // The agreements between the sections.
    let bots = bot_list.get("bots").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let lists_bot = |id: Option<&Value>| bots.iter().any(|bot| bot.get("id") == id);
    let bot_id = bot_summary.get("id");
    if [&bot_detail, &bot_create_response, &bot_identity_response].iter().any(|detail| detail.get("id") != bot_id)
        || !lists_bot(bot_id)
    {
        return fail("Canonical Bot fixture identities do not agree.");
    }
    let summaries: Vec<&Value> = std::iter::once(&bot_summary).chain(bots).chain([&bot_detail]).collect();
    for (index, left) in summaries.iter().enumerate() {
        if summaries[index + 1..].iter().any(|right| {
            left.get("id") == right.get("id")
                && left.get("revision") == right.get("revision")
                && !summaries_equal(left, right)
        }) {
            return fail("Same-revision Bot summary, list, and detail projections do not agree.");
        }
    }
    let semantic = |detail: &Value| detail.get("avatar").and_then(|avatar| avatar.get("semantic")).cloned();
    if ["name", "purpose", "instructions"].iter().any(|key| bot_create_response.get(key) != bot_create_request.get(key))
        || semantic(&bot_create_response).as_ref() != bot_create_request.get("avatar")
    {
        return fail("Bot create response does not apply the exact requested identity.");
    }
    if ["name", "purpose", "instructions"]
        .iter()
        .any(|key| bot_identity_request.get(key).is_some_and(|asked| bot_identity_response.get(key) != Some(asked)))
        || bot_identity_request
            .get("avatar")
            .is_some_and(|asked| semantic(&bot_identity_response).as_ref() != Some(asked))
    {
        return fail("Bot identity response does not apply the exact requested patch.");
    }
    let canonical_id = bot_id.and_then(Value::as_str);
    let conversations =
        bot_conversations.get("conversations").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if bot_conversation.get("botId") != bot_id
        || conversations.iter().any(|conversation| !lists_bot(conversation.get("botId")))
        || bot_conversation_query.get("botId").is_some_and(|id| !lists_bot(Some(id)))
        || bot_chat_create_response.bot_id.as_deref() != canonical_id
    {
        return fail("Canonical Bot conversation identities do not agree.");
    }
    let matching = conversations.iter().find(|conversation| {
        conversation.get("chatId") == bot_conversation.get("chatId")
            && conversation.get("revision") == bot_conversation.get("revision")
    });
    if matching != Some(&bot_conversation) {
        return fail("Same-revision Bot conversation and page projections do not agree.");
    }
    if chat.bot_id.as_deref() != canonical_id
        || text(&bot_chat_create_request, "providerId")
            .is_some_and(|asked| bot_chat_create_response.provider_id.as_deref() != Some(asked))
        || text(&bot_chat_create_request, "modelId")
            .is_some_and(|asked| bot_chat_create_response.model_id.as_deref() != Some(asked))
    {
        return fail("Canonical Chat response selections or Bot identity do not agree.");
    }
    let detail_access = member(record(&bot_detail, "Bot detail must be an object.")?, "access");
    if bot_policy.get("botId") != bot_id
        || bot_policy_update_response.get("botId") != bot_id
        || detail_access.get("botId") != bot_id
        || (bot_policy.get("revision") == detail_access.get("revision")
            && !access_views_equal(&bot_policy, detail_access))
    {
        return fail("Canonical Bot policy identities do not agree.");
    }
    if bot_detail.get("avatar") != Some(&bot_avatar) {
        return fail("Canonical Bot avatar and detail projections do not agree.");
    }

    let catalog = record(&bot_capability_catalog, "Bot capability catalog must be an object.")?;
    let model = |value: &Value, label: &str| {
        assert_available_chat_model(text(value, "providerId"), text(value, "modelId"), catalog, label)
    };
    model(&bot_chat_create_request, "Bot chat create request")?;
    for (projection, label) in [(&bot_chat_create_response, "Bot chat create response"), (&chat, "Canonical Bot Chat")]
    {
        assert_available_chat_model(projection.provider_id.as_deref(), projection.model_id.as_deref(), catalog, label)?;
    }
    let create_access = bot_create_request.get("access");
    if let Some(access) = create_access.filter(|access| text(access, "accessMode") == Some("full")) {
        model(access, "Bot create Full Access model")?;
    }
    if text(&bot_policy_update_request, "accessMode") == Some("full") {
        model(&bot_policy_update_request, "Bot policy Full Access model")?;
    }
    for (label, detail) in [
        ("Bot detail", &bot_detail),
        ("Bot create response", &bot_create_response),
        ("Bot identity response", &bot_identity_response),
    ] {
        if let Some(selection) = detail.get("modelSelection") {
            model(selection, label)?;
        }
    }
    let custom = |access: Option<&Value>| access.and_then(|access| access.get("custom")).cloned();
    for (label, selection) in [
        ("Bot detail", custom(bot_detail.get("access"))),
        ("Bot create response", custom(bot_create_response.get("access"))),
        ("Bot identity response", custom(bot_identity_response.get("access"))),
        ("Bot policy", custom(Some(&bot_policy))),
        ("Bot policy update response", custom(Some(&bot_policy_update_response))),
    ] {
        if let Some(selection) = selection.as_ref().and_then(Value::as_object) {
            validate_selection_against_catalog(selection, catalog, label, false)?;
        }
    }
    for (label, selection) in [
        ("Bot create request", custom(create_access)),
        ("Bot policy update request", custom(Some(&bot_policy_update_request))),
    ] {
        if let Some(selection) = selection.as_ref().and_then(Value::as_object) {
            validate_selection_against_catalog(selection, catalog, label, true)?;
        }
    }
    for (label, revision) in [
        ("Bot create request", create_access.and_then(|access| access.get("catalogRevision"))),
        ("Bot policy update request", bot_policy_update_request.get("catalogRevision")),
    ] {
        if revision.is_some_and(|revision| catalog.get("revision") != Some(revision)) {
            return fail(format!("{label} does not target the canonical catalog revision."));
        }
    }
    let created_access = bot_create_response.get("access").unwrap_or(&NULL);
    if let Some(access) = create_access {
        assert_access_request_matches_view(access, created_access, "Bot create")?;
    } else if text(created_access, "accessMode") != Some("full") {
        return fail("A Bot created without access must default to Full access.");
    }
    assert_access_request_matches_view(&bot_policy_update_request, &bot_policy_update_response, "Bot policy update")?;
    if avatar_upload_response != bot_avatar_metadata
        || bot_avatar.get("asset").is_some_and(|asset| asset != &bot_avatar_metadata)
    {
        return fail("Canonical Bot avatar metadata fixtures do not agree.");
    }

    Ok(BotContractFixture {
        contract_revision,
        bot_attachments: gated(
            obj,
            "botAttachments",
            contract_revision,
            BOT_ATTACHMENTS_CONTRACT_REVISION,
            "Bot attachment fixtures require contract revision",
            |value| parse_bot_attachments_fixture(value).map(|()| value.clone()),
        )?,
        bot_activity: gated(
            obj,
            "botActivity",
            contract_revision,
            BOT_ACTIVITY_CONTRACT_REVISION,
            "Bot activity fixtures require contract revision",
            |value| parse_bot_activity_fixture(value).map(|()| value.clone()),
        )?,
        bot_handoffs: gated(
            obj,
            "botHandoffs",
            contract_revision,
            BOT_HANDOFFS_CONTRACT_REVISION,
            "Bot hand-off fixtures require contract revision",
            parse_bot_handoffs_fixture,
        )?,
        bot_issues: gated(
            obj,
            "botIssues",
            contract_revision,
            BOT_ISSUES_CONTRACT_REVISION,
            "Bot issue fixtures require contract revision",
            parse_bot_issues_fixture,
        )?,
        bot_images: gated(
            obj,
            "botImages",
            contract_revision,
            BOT_IMAGES_CONTRACT_REVISION,
            "Bot image fixtures require contract revision",
            parse_bot_images_fixture,
        )?,
        spending: gated(
            obj,
            "spending",
            contract_revision,
            SPENDING_LIMITS_CONTRACT_REVISION,
            "Spending fixtures require contract revision",
            parse_spending_fixture,
        )?,
        bot_access_requests: gated(
            obj,
            "botAccessRequests",
            contract_revision,
            BOT_ACCESS_REQUESTS_CONTRACT_REVISION,
            "Bot access fixtures require revision",
            parse_bot_access_requests_fixture,
        )?,
        bot_plans: gated(
            obj,
            "botPlans",
            contract_revision,
            BOT_PLANS_CONTRACT_REVISION,
            "Bot plan fixtures require revision",
            parse_bot_plans_fixture,
        )?,
        bot_allowed: gated(
            obj,
            "botAllowed",
            contract_revision,
            BOT_ALLOWED_CONTRACT_REVISION,
            "Bot allowed fixtures require revision",
            parse_bot_allowed_fixture,
        )?,
        legacy_non_negotiating,
        chat_skills,
        bot_summary,
        bot_list,
        bot_detail,
        bot_avatar,
        bot_create_request,
        bot_create_response,
        bot_identity_request,
        bot_identity_response,
        bot_conversation,
        bot_conversations,
        bot_conversation_query,
        bot_chat_create_request,
        bot_chat_create_response,
        bot_capability_catalog,
        bot_policy,
        bot_policy_update_request,
        bot_policy_update_response,
        bot_avatar_metadata,
        bot_session,
        bot_session_needs_model,
        bot_session_events,
        bot_session_cards,
        bot_routines,
        bot_presets,
        bot_memory,
        bot_routine_suggestions,
        bot_routine_notifications,
    })
}
